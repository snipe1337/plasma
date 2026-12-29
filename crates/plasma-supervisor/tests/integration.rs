use plasma_core::{ProcessSpec, ProcessStatus};
use plasma_platform::PlasmaPaths;
use plasma_supervisor::{Supervisor, SupervisorConfig};
use std::time::Duration;

fn temp_paths(tag: &str) -> PlasmaPaths {
    let dir = std::env::temp_dir().join(format!(
        "plasma-sup-test-{tag}-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
    ));
    let paths = PlasmaPaths::new(&dir);
    paths.ensure_dirs().unwrap();
    paths
}

#[tokio::test]
async fn test_lifecycle_scale_dump_resurrect() {
    let paths = temp_paths("lifecycle");
    let script_path = paths.home.join("worker.js");
    std::fs::write(
        &script_path,
        r#"
console.log("hello from plasma worker " + (process.env.NODE_APP_INSTANCE || "0"));
setInterval(() => {}, 1000);
"#,
    )
    .unwrap();

    let sup = Supervisor::new(paths.clone(), SupervisorConfig::default());

    let mut spec = ProcessSpec::new("worker", script_path.to_string_lossy().to_string());
    spec.instances = 1;
    spec.restart.kill_timeout_ms = 200;
    let launched = sup.start_spec(spec).await.expect("start worker");
    assert_eq!(launched.len(), 1);
    assert_eq!(launched[0].status, ProcessStatus::Online);

    // poll briefly for stdout to be flushed (handles cold node startup)
    let mut out_log = String::new();
    for _ in 0..40 {
        out_log = std::fs::read_to_string(&launched[0].resolved_out_log).unwrap_or_default();
        if out_log.contains("hello from plasma worker 0") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let err_log = std::fs::read_to_string(&launched[0].resolved_err_log).unwrap_or_default();
    assert!(
        out_log.contains("hello from plasma worker 0"),
        "got out: '{out_log}', err: '{err_log}'"
    );

    let scaled_up = sup.scale_app("worker", "+2").await.expect("scale +2");
    assert_eq!(scaled_up.len(), 3);
    let scaled_down = sup.scale_app("worker", "-1").await.expect("scale -1");
    assert_eq!(scaled_down.len(), 2);

    // atomic dump & backup
    let saved = sup.dump(false).await.expect("dump");
    assert_eq!(saved, 2);
    assert!(paths.dump_file.exists());

    // delete all and resurrect from dump
    let deleted = sup.delete_target("all").await.expect("delete all");
    assert_eq!(deleted, 2);
    assert!(sup.list().await.is_empty());

    // resurrect (first instance name matches; duplicates skipped)
    let res = sup.resurrect().await.expect("resurrect");
    assert!(!res.is_empty());

    sup.shutdown_all(false).await;
    let _ = std::fs::remove_dir_all(&paths.home);
}

#[tokio::test]
async fn test_crash_recovery_and_stop_exit_codes() {
    let paths = temp_paths("crash");
    let crash_script = paths.home.join("crash.js");
    std::fs::write(&crash_script, "console.error('boom'); process.exit(1);\n").unwrap();

    let sup = Supervisor::new(paths.clone(), SupervisorConfig::default());

    let mut spec = ProcessSpec::new("crasher", crash_script.to_string_lossy().to_string());
    spec.restart.max_restarts = 2;
    spec.restart.min_uptime_ms = 5_000;
    spec.restart.restart_delay_ms = 50;
    let _ = sup.start_spec(spec).await.expect("start crasher");

    let mut list = sup.list().await;
    for _ in 0..100 {
        if list.len() == 1 && list[0].status == ProcessStatus::Errored {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        list = sup.list().await;
    }
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].status, ProcessStatus::Errored);
    assert!(list[0].crash_loop);

    let history = sup.get_crash_history(Some("crasher"), 10).await;
    assert!(!history.is_empty());
    assert!(history
        .iter()
        .any(|r| r.reason.contains("max restarts") || r.exit_code == Some(1)));

    // stop_exit_codes test
    let ok_script = paths.home.join("exit42.js");
    std::fs::write(&ok_script, "process.exit(42);\n").unwrap();
    let mut s2 = ProcessSpec::new("clean42", ok_script.to_string_lossy().to_string());
    s2.restart.stop_exit_codes = vec![42];
    let _ = sup.start_spec(s2).await.expect("start clean42");
    let mut info2 = sup.list_by_target("clean42").await.unwrap();
    for _ in 0..100 {
        if info2[0].status == ProcessStatus::Stopped {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        info2 = sup.list_by_target("clean42").await.unwrap();
    }
    assert_eq!(info2[0].status, ProcessStatus::Stopped);
    assert_eq!(info2[0].restart_time, 0);

    sup.shutdown_all(false).await;
    let _ = std::fs::remove_dir_all(&paths.home);
}

#[tokio::test]
async fn test_logs_survive_invalid_utf8_and_flush() {
    let paths = temp_paths("utf8logs");
    let script = paths.home.join("bytes.js");
    std::fs::write(
        &script,
        r#"
process.stdout.write(Buffer.from([0xff, 0xfe, 0x0a]));
process.stdout.write("after-bad-utf8-stdout\n");
process.stderr.write(Buffer.from([0xc3, 0x28, 0x0a]));
process.stderr.write("after-bad-utf8-stderr\n");
setInterval(() => {}, 1000);
"#,
    )
    .unwrap();

    let sup = Supervisor::new(paths.clone(), SupervisorConfig::default());
    let mut spec = ProcessSpec::new("bytes", script.to_string_lossy().to_string());
    spec.restart.kill_timeout_ms = 200;
    let launched = sup.start_spec(spec).await.expect("start bytes");

    let mut out = String::new();
    let mut err = String::new();
    for _ in 0..50 {
        out = std::fs::read_to_string(&launched[0].resolved_out_log).unwrap_or_default();
        err = std::fs::read_to_string(&launched[0].resolved_err_log).unwrap_or_default();
        if out.contains("after-bad-utf8-stdout") && err.contains("after-bad-utf8-stderr") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(out.contains("after-bad-utf8-stdout"), "out was: {out:?}");
    assert!(err.contains("after-bad-utf8-stderr"), "err was: {err:?}");

    sup.flush_logs(Some("bytes")).await.expect("flush bytes");
    let out_after = std::fs::read_to_string(&launched[0].resolved_out_log).unwrap_or_default();
    assert!(
        out_after.is_empty(),
        "expected empty out log after flush, got {out_after:?}"
    );

    sup.shutdown_all(false).await;
    let _ = std::fs::remove_dir_all(&paths.home);
}
