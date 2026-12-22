//! End-to-end integration parity tests simulating:
//! 1. An Android phone's ADB daemon + `NativeDexServer` (`DXND1` v7 on port 37125) to verify
//!    byte-for-byte parity with the reverse-engineered `.NET` DX-Manager protocol.
//! 2. `SessionSupervisor` probing a mock system `scrcpy` binary (`--version`), launching with
//!    adapted flags, streaming logs asynchronously, and tearing down cleanly with zero zombies.

use dex_core::protocol::native_dex::NATIVE_DEX_HELPER_SHA256;
use dex_core::{DisplayConfig, DisplayMode, SessionSettings};
use dex_transport::{
    probe_scrcpy_version, sha256_hex, AdbClient, NativeDexClient, NativeDexLaunchOptions,
    SessionEventMsg, SessionSupervisor, EMBEDDED_NATIVE_DEX_JAR,
};
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

async fn read_adb_cmd(stream: &mut TcpStream) -> Option<String> {
    let mut len_hex = [0u8; 4];
    stream.read_exact(&mut len_hex).await.ok()?;
    let len = usize::from_str_radix(std::str::from_utf8(&len_hex).ok()?, 16).ok()?;
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf).await.ok()?;
    String::from_utf8(buf).ok()
}

#[tokio::test]
async fn full_dotnet_native_dex_handshake_configure_heartbeat_stop_parity() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let saw_overlay_clear_check = Arc::new(AtomicBool::new(false));
    let saw_exact_jar_upload = Arc::new(AtomicBool::new(false));
    let saw_launch = Arc::new(AtomicBool::new(false));
    let saw_configure = Arc::new(AtomicBool::new(false));
    let saw_viewer = Arc::new(AtomicBool::new(false));
    let ping_count = Arc::new(AtomicUsize::new(0));
    let saw_stop = Arc::new(AtomicBool::new(false));

    let f_overlay = saw_overlay_clear_check.clone();
    let f_jar = saw_exact_jar_upload.clone();
    let f_launch = saw_launch.clone();
    let f_cfg = saw_configure.clone();
    let f_viewer = saw_viewer.clone();
    let f_ping = ping_count.clone();
    let f_stop = saw_stop.clone();

    let server_task = tokio::spawn(async move {
        let mut uploaded_jar = false;
        while let Ok((mut stream, _)) = listener.accept().await {
            let Some(cmd1) = read_adb_cmd(&mut stream).await else {
                continue;
            };
            assert_eq!(cmd1, "host:transport:R5CT999DEX");
            stream.write_all(b"OKAY").await.unwrap();

            let Some(cmd2) = read_adb_cmd(&mut stream).await else {
                continue;
            };
            stream.write_all(b"OKAY").await.unwrap();

            if cmd2 == "shell:settings get global overlay_display_devices" {
                f_overlay.store(true, Ordering::Relaxed);
                stream.write_all(b"null\n").await.unwrap();
            } else if cmd2.starts_with("shell:sha256sum /data/local/tmp/dxm-github-native-") {
                if uploaded_jar {
                    let line = format!(
                        "{NATIVE_DEX_HELPER_SHA256}  /data/local/tmp/dxm-github-native-fa143f8726ba0833.jar\n"
                    );
                    stream.write_all(line.as_bytes()).await.unwrap();
                }
            } else if cmd2 == "sync:" {
                let mut tag = [0u8; 4];
                stream.read_exact(&mut tag).await.unwrap();
                assert_eq!(&tag, b"SEND");
                let mut slen = [0u8; 4];
                stream.read_exact(&mut slen).await.unwrap();
                let mut spec = vec![0u8; u32::from_le_bytes(slen) as usize];
                stream.read_exact(&mut spec).await.unwrap();
                let spec_str = String::from_utf8(spec).unwrap();
                assert!(
                    spec_str.starts_with("/data/local/tmp/dxm-github-native-fa143f8726ba0833.jar,")
                );

                let mut received = Vec::new();
                loop {
                    stream.read_exact(&mut tag).await.unwrap();
                    let mut nbuf = [0u8; 4];
                    stream.read_exact(&mut nbuf).await.unwrap();
                    let n = u32::from_le_bytes(nbuf) as usize;
                    if &tag == b"DATA" {
                        let mut chunk = vec![0u8; n];
                        stream.read_exact(&mut chunk).await.unwrap();
                        received.extend_from_slice(&chunk);
                    } else if &tag == b"DONE" {
                        break;
                    }
                }
                assert_eq!(sha256_hex(&received), NATIVE_DEX_HELPER_SHA256);
                assert_eq!(received.len(), EMBEDDED_NATIVE_DEX_JAR.len());
                uploaded_jar = true;
                f_jar.store(true, Ordering::Relaxed);
                stream.write_all(b"OKAY\0\0\0\0").await.unwrap();
            } else if cmd2 == "shell:dumpsys power" {
                stream.write_all(b"  mWakefulness=Awake\n").await.unwrap();
            } else if cmd2 == "shell:settings get global stay_on_while_plugged_in" {
                stream.write_all(b"null\n").await.unwrap();
            } else if cmd2.contains("NativeDexServer launch ") {
                assert!(cmd2
                    .contains("CLASSPATH=/data/local/tmp/dxm-github-native-fa143f8726ba0833.jar"));
                assert!(cmd2.contains("1920 1080 160 30 basic 1 missing 0 1"));
                let tok = cmd2
                    .split_whitespace()
                    .skip_while(|&s| s != "launch")
                    .nth(1)
                    .unwrap();
                f_launch.store(true, Ordering::Relaxed);
                let out = format!("DXND1|{tok}|LAUNCHED|1\n");
                stream.write_all(out.as_bytes()).await.unwrap();
            } else if cmd2 == "tcp:37125" {
                let fc = f_cfg.clone();
                let fv = f_viewer.clone();
                let fp = f_ping.clone();
                let fs = f_stop.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(stream);
                    let mut line = String::new();
                    while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
                        let parts: Vec<&str> = line.split_whitespace().collect();
                        if parts.len() >= 2 {
                            let tok = parts[1];
                            match parts[0] {
                                "ATTACH" => {
                                    let reply =
                                        format!("DXND1|{tok}|READY|2|1920|1080|160|4242|4243\n");
                                    reader.get_mut().write_all(reply.as_bytes()).await.unwrap();
                                }
                                "CONFIGURE" => {
                                    assert_eq!(parts[2], "30");
                                    assert_eq!(parts[3], "basic");
                                    assert_eq!(parts[4], "1");
                                    assert_eq!(parts[5], "missing");
                                    fc.store(true, Ordering::Relaxed);
                                    let reply = format!("DXND1|{tok}|CONFIGURED|30\n");
                                    reader.get_mut().write_all(reply.as_bytes()).await.unwrap();
                                    break;
                                }
                                "VIEWER" => {
                                    if parts.get(2) == Some(&"1") {
                                        fv.store(true, Ordering::Relaxed);
                                    }
                                    let reply = format!("DXND1|{tok}|VIEWER|1\n");
                                    reader.get_mut().write_all(reply.as_bytes()).await.unwrap();
                                }
                                "PING" => {
                                    fp.fetch_add(1, Ordering::Relaxed);
                                }
                                "STOP" => {
                                    fs.store(true, Ordering::Relaxed);
                                    let reply = format!("DXND1|{tok}|STOPPED|1\n");
                                    reader.get_mut().write_all(reply.as_bytes()).await.unwrap();
                                    break;
                                }
                                _ => {}
                            }
                        }
                        line.clear();
                    }
                });
            }
        }
    });

    let adb = AdbClient::new(addr);
    let journal_dir = std::env::temp_dir().join("dx-manager-parity-test-journal");
    let _ = std::fs::remove_dir_all(&journal_dir);
    let opts = NativeDexLaunchOptions {
        custom_jar_path: None,
        journal_dir: journal_dir.clone(),
        stay_awake: true,
        restore_stay_awake: true,
        keep_bluetooth_audio: true,
    };

    let mut client = NativeDexClient::start(&adb, "R5CT999DEX", &DisplayConfig::default(), &opts)
        .await
        .expect("NativeDeX start should succeed against mock .NET-compatible server");

    assert_eq!(client.ready().display_id, 2);
    assert_eq!(client.ready().width, 1920);
    assert_eq!(client.ready().height, 1080);

    client.set_viewer_active(true, true);
    tokio::time::sleep(std::time::Duration::from_millis(650)).await;

    let clean = client.stop().await.unwrap();
    assert!(clean);

    assert!(saw_overlay_clear_check.load(Ordering::Relaxed));
    assert!(saw_exact_jar_upload.load(Ordering::Relaxed));
    assert!(saw_launch.load(Ordering::Relaxed));
    assert!(saw_configure.load(Ordering::Relaxed));
    assert!(saw_viewer.load(Ordering::Relaxed));
    assert!(ping_count.load(Ordering::Relaxed) >= 1);
    assert!(saw_stop.load(Ordering::Relaxed));

    server_task.abort();
    let _ = std::fs::remove_dir_all(&journal_dir);
}

#[tokio::test]
async fn session_supervisor_probes_mock_scrcpy_streams_logs_and_stops_cleanly() {
    // Bind a dummy loopback listener to satisfy `adb.ensure_server_running()`.
    let adb_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let adb_addr = adb_listener.local_addr().unwrap();
    let adb_accept =
        tokio::spawn(async move { while let Ok((_s, _)) = adb_listener.accept().await {} });

    let script_path =
        std::env::temp_dir().join(format!("dxm-mock-scrcpy-{}.sh", std::process::id()));
    let script = r#"#!/usr/bin/env bash
if [ "${1:-}" = "--version" ]; then
    echo "scrcpy 3.1.1 <https://github.com/Genymobile/scrcpy>"
    echo " - SDL: 2.30.8"
    exit 0
fi
trap 'echo "MOCK_SIGTERM_RECEIVED"; exit 0' TERM
echo "MOCK_ARGS: $*"
sleep 30 &
wait $!
"#;
    std::fs::write(&script_path, script).unwrap();
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();

    let tool = probe_scrcpy_version(Some(script_path.to_str().unwrap()))
        .await
        .expect("probe should parse mock scrcpy 3.1.1");
    assert_eq!((tool.version.major, tool.version.minor), (3, 1));
    assert!(tool.version.supports_new_display());

    let supervisor = Arc::new(SessionSupervisor::new());
    let (tx, rx) = async_channel::unbounded::<SessionEventMsg>();
    let settings = SessionSettings {
        mode: DisplayMode::VirtualDisplay,
        width: 1920,
        height: 1080,
        dpi: 160,
        ..SessionSettings::default()
    };

    supervisor
        .start(
            AdbClient::new(adb_addr),
            "R5CTMOCK".to_string(),
            "Galaxy S24".to_string(),
            settings,
            Some(script_path.to_string_lossy().into_owned()),
            None,
            tx,
        )
        .await
        .expect("supervisor should spawn mock scrcpy");

    assert!(supervisor.is_running().await);

    // Wait briefly for stdout log line containing MOCK_ARGS.
    let mut saw_new_display_arg = false;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(3);
    while tokio::time::Instant::now() < deadline {
        if let Ok(Ok(SessionEventMsg::Log { message, .. })) =
            tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv()).await
        {
            if message.contains("MOCK_ARGS:") && message.contains("--new-display=1920x1080/160") {
                saw_new_display_arg = true;
                break;
            }
        }
    }
    assert!(
        saw_new_display_arg,
        "mock scrcpy should receive adapted --new-display=1920x1080/160 argument"
    );

    // Stop cleanly and confirm zero zombies / supervisor idle.
    supervisor.stop_and_wait().await;
    assert!(!supervisor.is_running().await);

    adb_accept.abort();
    let _ = std::fs::remove_file(&script_path);
}
