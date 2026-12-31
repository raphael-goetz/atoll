//! What uses up the automatic restarts of a server, and what gives them back.

use atoll_control::MAX_RESTARTS;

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

    /// Time passes until the next report says that the server is ready.
    fn wait(&mut self, seconds: u64) {
        self.now = self.now.checked_add(Duration::from_secs(seconds)).unwrap();
        self.beat();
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

#[test]
fn ten_minutes_of_readiness_give_every_restart_back() {
    let dir = TempDir::new().unwrap();
    let mut dev = Dev::new(&dir, false);
    for _ in 0..3 {
        dev.ready();
        dev.ends("process_exit");
    }
    dev.ready();
    dev.wait(300);
    // Its first player came and its last one left. That is no break.
    dev.report(Intent::Run, &["allocated", "ready"]);
    dev.wait(299);
    assert_eq!(dev.counts(), Some((3, 0)));
    dev.wait(1);
    assert_eq!(dev.counts(), Some((0, 0)));
    dev.ends("process_exit");
    assert_eq!(dev.counts(), Some((1, 0)));
}

#[test]
fn a_crash_loop_still_ends_when_every_run_lasts_nine_minutes() {
    let dir = TempDir::new().unwrap();
    let mut dev = Dev::new(&dir, false);
    for restarts in 0..=MAX_RESTARTS {
        assert_eq!(dev.counts(), Some((restarts, 0)));
        dev.ready();
        dev.wait(540);
        dev.ends("process_exit");
    }
    assert_eq!(dev.counts(), None);
}
