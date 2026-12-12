//! Compiled only on the QA host. The release package contains no test modules.
use std::io::{self, Read};

fn main() {
    let mut raw = String::new();
    io::stdin().read_to_string(&mut raw).unwrap();
    assert!(std::env::vars().next().is_none());
    if raw.contains("\"phase\":\"operation\"") {
        assert!(raw.contains("\"state\":null"), "operation was replayed");
        println!(r#"{{"result":42,"state":42,"schedule":[{{"name":"task","run_at":{},"payload":{{}}}}],"bind":{{"name":"delivery","reference":"test"}}}}"#,
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs());
    } else if raw.contains("\"phase\":\"query\"") {
        println!("{{\"result\":{}}}", raw.contains("\"state\":42"));
    } else if raw.contains("\"phase\":\"command\"") {
        println!(r#"{{"result":{{"text":"hello","buttons":[{{"label":"more","callback":"more","data":"yes"}}]}}}}"#);
    } else if raw.contains("\"phase\":\"callback\"") {
        println!(r#"{{"result":{{"text":"ok"}}}}"#);
    } else {
        println!(r#"{{"result":true}}"#);
    }
}
