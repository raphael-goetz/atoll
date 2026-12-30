//! A reusable match step has no obligation to implement a whole game.
use atoll_game_sdk::steps::Guest;

struct Counter;

impl Guest for Counter {
    fn start(name: String, settings: String) -> Result<(), String> {
        assert_eq!(name, "begin");
        assert_eq!(settings, r#"{"needed":3}"#);
        Ok(())
    }
    fn invoke(name: String, arguments: String) -> Result<String, String> {
        assert_eq!(name, "count");
        Ok(arguments)
    }
    fn finish(name: String) -> Result<(), String> {
        assert_eq!(name, "done");
        Ok(())
    }
}

#[test]
fn the_host_can_call_a_single_step_between_its_lifecycle_functions() {
    Counter::start("begin".into(), r#"{"needed":3}"#.into()).unwrap();
    assert_eq!(Counter::invoke("count".into(), "3".into()).unwrap(), "3");
    Counter::finish("done".into()).unwrap();
}
