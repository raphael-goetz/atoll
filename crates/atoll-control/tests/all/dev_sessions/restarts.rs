//! What uses up the automatic restarts of a server.

use super::*;

impl Dev {
    /// The server ends by itself, and its node asks for the next lifetime.
    fn ends(&self, reason: &str) {
        let a = self.poll().assignments.remove(0).assignment;
        change::<Report>(
            &self.store,
            self.agent,
            self.now,
            json!({
                "network_id":self.node.network_id,"node_id":self.node.node_id,
                "instance_id":a.id,"generation":a.generation,"phase":"failed",
                "reason":reason,"restart":true
            }),
        );
    }

    /// Restarts and port tries of the server. Nothing once it stays down.
    fn counts(&self) -> Option<(u32, u32)> {
        let a = self.poll().assignments.pop()?.assignment;
        Some((a.restarts, a.port_tries))
    }
}

#[test]
fn a_port_that_another_program_took_costs_no_restart() {
    let dir = TempDir::new().unwrap();
    let dev = Dev::new(&dir, false);
    let taken = || {
        dev.report(Intent::Run, &["preparing"]);
        dev.ends("port_busy");
    };
    for tries in 1..=3 {
        taken();
        assert_eq!(dev.counts(), Some((0, tries)));
    }
    // The fourth port was free. The first crash costs the first restart.
    dev.ready();
    dev.ends("process_exit");
    assert_eq!(dev.counts(), Some((1, 0)));
    for _ in 0..4 {
        taken();
    }
    assert_eq!(dev.counts(), None);
}
