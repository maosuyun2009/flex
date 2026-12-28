//! Opt-in transport check. Never type into an existing user terminal.
use flex_engine::{Connectivity, Engine, TerminalListener};
use shrew_core::TerminalStatus;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

struct Observer;
impl TerminalListener for Observer {
    fn frame_ready(&self) {}
    fn status_changed(&self, s: TerminalStatus) {
        eprintln!("terminal: {s:?}");
    }
    fn clipboard(&self, _: String) {}
    fn size_changed(&self, _: u16, _: u16) {}
    fn input_failed(&self, msg: String) {
        eprintln!("input failed: {msg}");
    }
}
fn wait(mut ready: impl FnMut() -> bool) {
    let until = Instant::now() + Duration::from_secs(35);
    while !ready() {
        assert!(Instant::now() < until, "Rex operation timed out");
        std::thread::sleep(Duration::from_millis(50));
    }
}
#[test]
#[ignore = "set FLEX_SSH_ENDPOINT to ssh://alias"]
fn existing_rex() {
    let ep = std::env::var("FLEX_SSH_ENDPOINT").unwrap();
    assert!(ep.starts_with("ssh://"));
    let engine = Engine::new(
        None,
        "flex-transport-test",
        Arc::new(|| {}),
        Arc::new(|_| {}),
    );
    let server = engine.add_server("", &ep).unwrap();
    wait(
        || match &engine.state().server(&server).unwrap().connectivity {
            Connectivity::Online => true,
            Connectivity::Offline { error, .. } => panic!("{ep}: {error}"),
            _ => false,
        },
    );
    let state = engine.state();
    let snapshot = state.server(&server).unwrap();
    let alias = ep.trim_start_matches("ssh://");
    if alias.parse::<std::net::IpAddr>().is_err() {
        assert_eq!(snapshot.name, alias);
    }
    assert_eq!(snapshot.address, ep);
    assert!(!snapshot.is_local);
    let sessions = &snapshot.sessions;
    println!("{ep}: online, {} sessions", sessions.len());
    let Ok(id) = std::env::var("FLEX_SSH_SESSION") else {
        return;
    };
    wait(|| {
        engine
            .state()
            .server(&server)
            .unwrap()
            .sessions
            .iter()
            .any(|s| s.id == id && s.block_count() > 0)
    });
    let state = engine.state();
    let sessions = &state.server(&server).unwrap().sessions;
    let session = sessions
        .iter()
        .find(|s| s.id == id)
        .expect("session not found");
    let block = session
        .windows
        .iter()
        .flat_map(|w| &w.blocks)
        .find(|b| b.creator_name == "com.superlogical.terminal")
        .expect("no terminal");
    let open = || {
        engine
            .open_terminal(&server, &id, &block.id, Arc::new(Observer))
            .unwrap()
    };
    let terminal = open();
    wait(|| terminal.status() == TerminalStatus::Live && !terminal.all_text().trim().is_empty());
    println!("decoded visible terminal content");
    if let Ok(label) = std::env::var("FLEX_SSH_ECHO") {
        assert!(label.starts_with("flex-echo-") && session.label == label);
        assert!(terminal.all_text().contains(&format!("ready-{label}")));
        terminal.take_control();
        terminal.send_text("flex123\r");
        wait(|| terminal.all_text().contains("received-flex123"));
        println!("echo received");
        terminal.close();
        drop(terminal);
        let again = open();
        wait(|| {
            again.status() == TerminalStatus::Live && again.all_text().contains("received-flex123")
        });
        println!("echo and reattach verified");
        again.close();
    } else {
        terminal.close();
    }
}
