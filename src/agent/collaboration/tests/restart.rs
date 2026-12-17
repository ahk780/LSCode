//! Runs the writer and the resumed engine in separate test processes. Neither
//! changes the test runner's environment or points at a real session directory.
use super::*;
use std::fs;

#[tokio::test(flavor = "current_thread")]
async fn journal_across_processes() {
    let Ok(step) = std::env::var("LSCODE_TEST_JOURNAL_STEP") else {
        let work = Temp(std::env::temp_dir().join(format!("ls-resume-{}", uuid::Uuid::new_v4().simple())));
        fs::create_dir_all(work.0.join("project")).unwrap();
        for step in ["write", "resume"] {
            let test = format!("{}::journal_across_processes", module_path!().split_once("::").unwrap().1);
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", &test, "--nocapture"])
                .current_dir(work.0.join("project"))
                .env("LSCODE_HOME", work.0.join("home"))
                .env("TMP", &work.0)
                .env("TEMP", &work.0)
                .env("TMPDIR", &work.0)
                .env("LSCODE_REWIND_JOURNAL", "1")
                .env("LSCODE_TEST_JOURNAL_STEP", step)
                .output()
                .unwrap();
            let report = String::from_utf8_lossy(&child.stdout);
            assert!(child.status.success() && report.contains("1 passed"), "{step}: {report}\n{}", String::from_utf8_lossy(&child.stderr));
        }
        return;
    };
    let _ = rustls::crypto::ring::default_provider().install_default();
    let project = std::env::current_dir().unwrap();
    let root = project.parent().unwrap();
    assert!(root.file_name().unwrap().to_string_lossy().starts_with("ls-resume-"));
    assert_eq!(crate::settings::home_dir(), root.join("home"));
    if step == "write" {
        let mut h = harness(
            |input| {
                let done = input["messages"].as_array().unwrap().iter().any(|m| m["role"] == "tool");
                if done { (reply("Applied."), 0) } else { (write_call("untracked.txt", "新しい\r\n"), 0) }
            },
            PermissionMode::Full,
            false,
        )
        .await;
        // The harness allocates an isolated project of its own. Preserve it for the second process.
        let home = h.cwd.0.join("home");
        let dir = h.cwd.0.join("project");
        let Event::State(initial) = h.until(|e| matches!(e, Event::State(_))).await else { unreachable!() };
        h.handle.send(Command::Submit("Create an untracked note.".into()));
        h.end(TurnEnd::Done).await;
        let id = initial.session;
        let path = crate::history::journal_file(&id);
        assert!(path.is_file(), "No journal at {}", path.display());
        assert!(crate::history::load(&id).is_ok(), "No session {id}");
        assert_eq!(fs::read(dir.join("untracked.txt")).unwrap(), "新しい\r\n".as_bytes());
        fs::write(dir.join("untracked.txt"), "manual change").unwrap();
        // Move the harness workspace's automatic cleanup to the parent.
        fs::write(root.join("restart.json"), serde_json::to_vec(&(home, dir, id)).unwrap()).unwrap();
        std::mem::forget(h.cwd);
        return;
    }
    let (home, dir, id): (PathBuf, PathBuf, String) = serde_json::from_slice(&fs::read(root.join("restart.json")).unwrap()).unwrap();
    assert!(home.parent().unwrap().file_name().unwrap().to_string_lossy().starts_with("ls-collab-test-"));
    assert_eq!(dir, home.parent().unwrap().join("project"));
    assert!(home.starts_with(root));
    crate::settings::TEST_HOME.with(|h| *h.borrow_mut() = Some(home));
    let file = dir.join("untracked.txt");
    let (handle, mut events) = spawn(EngineConfig {
        api: Api::new(None).unwrap(),
        cwd: dir,
        settings: Settings { sounds_off: true, auto_update_off: true, mcp_off: vec!["*".into()], ..Settings::default() },
        remote: RemoteConfig::guest(),
        models: vec![],
    })
    .unwrap();
    handle.send(Command::Resume(id.clone()));
    tokio::time::timeout(Duration::from_secs(12), async {
        while let Some(e) = events.recv().await {
            if matches!(&e,Event::Notice(t) if t.contains("Restored 1 file checkpoints")) {
                break;
            }
        }
        handle.send(Command::Undo(Some(1)));
        while let Some(e) = events.recv().await {
            if matches!(&e,Event::Error(t) if t.contains("Chat preserved")) {
                break;
            }
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), "manual change");
        fs::write(&file, "新しい\r\n").unwrap();
        handle.send(Command::Undo(Some(1)));
        while let Some(e) = events.recv().await {
            if matches!(&e,Event::Notice(t) if t.contains("Rewound to before")) {
                break;
            }
        }
        assert!(!file.exists());
        handle.send(Command::Redo);
        while let Some(e) = events.recv().await {
            if matches!(&e,Event::Notice(t) if t.contains("Redone")) {
                break;
            }
        }
        assert_eq!(fs::read(&file).unwrap(), "新しい\r\n".as_bytes());
    })
    .await
    .expect("No rewind response after resume");
    let journal = crate::history::journal_file(&id);
    assert!(journal.exists());
    assert!(crate::history::delete(&id).unwrap());
    assert!(!journal.exists());
}
