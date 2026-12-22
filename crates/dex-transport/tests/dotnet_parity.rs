//! End-to-end integration parity tests simulating an Android phone's ADB daemon,
//! `NativeDexServer` (`DXND1` v7 on port 37125), and `scrcpy-server` 3.3.4 (`send_dummy_byte=true`)
//! to verify byte-for-byte parity with the reverse-engineered `.NET` DX-Manager protocol.

use dex_core::protocol::native_dex::NATIVE_DEX_HELPER_SHA256;
use dex_core::protocol::scrcpy::{
    AudioCodec, DeviceMetaHeader, VideoCodec, VideoStreamHeader, DEVICE_NAME_LEN,
};
use dex_core::DisplayConfig;
use dex_transport::{
    launch_scrcpy_session, sha256_hex, AdbClient, NativeDexClient, NativeDexLaunchOptions,
    ScrcpyLaunchOptions, EMBEDDED_NATIVE_DEX_JAR, EMBEDDED_SCRCPY_VERSION,
};
use std::io::Read;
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
                assert!(cmd2.contains("1920 1080 240 30 basic 1 missing 0 1"));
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
                                        format!("DXND1|{tok}|READY|2|1920|1080|240|4242|4243\n");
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
async fn scrcpy_launcher_consumes_dummy_byte_and_aligns_dex_video_stream() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server_task = tokio::spawn(async move {
        let mut abstract_count = 0usize;
        while let Ok((mut stream, _)) = listener.accept().await {
            let Some(_) = read_adb_cmd(&mut stream).await else {
                continue;
            };
            stream.write_all(b"OKAY").await.unwrap();
            let Some(cmd2) = read_adb_cmd(&mut stream).await else {
                continue;
            };
            stream.write_all(b"OKAY").await.unwrap();

            if cmd2 == "sync:" {
                let mut tag = [0u8; 4];
                stream.read_exact(&mut tag).await.unwrap();
                let mut slen = [0u8; 4];
                stream.read_exact(&mut slen).await.unwrap();
                let mut spec = vec![0u8; u32::from_le_bytes(slen) as usize];
                stream.read_exact(&mut spec).await.unwrap();
                loop {
                    stream.read_exact(&mut tag).await.unwrap();
                    let mut nbuf = [0u8; 4];
                    stream.read_exact(&mut nbuf).await.unwrap();
                    let n = u32::from_le_bytes(nbuf) as usize;
                    if &tag == b"DATA" {
                        let mut chunk = vec![0u8; n];
                        stream.read_exact(&mut chunk).await.unwrap();
                    } else if &tag == b"DONE" {
                        break;
                    }
                }
                stream.write_all(b"OKAY\0\0\0\0").await.unwrap();
            } else if cmd2.starts_with("shell:CLASSPATH=") {
                assert!(cmd2.contains("display_id=2"));
                assert!(cmd2.contains("send_dummy_byte=true"));
                tokio::spawn(async move {
                    let mut b = [0u8; 16];
                    let _ = stream.read(&mut b).await;
                });
            } else if cmd2.starts_with("localabstract:scrcpy_") {
                abstract_count += 1;
                if abstract_count == 1 {
                    // Video socket: 1-byte dummy 0x00 + 64B DeviceMeta + 12B VideoStreamHeader
                    stream.write_all(&[0x00]).await.unwrap();
                    let mut meta = [0u8; DEVICE_NAME_LEN];
                    let name = b"Galaxy S26 Ultra";
                    meta[..name.len()].copy_from_slice(name);
                    stream.write_all(&meta).await.unwrap();
                    let mut hdr = [0u8; VideoStreamHeader::WIRE_LEN];
                    VideoStreamHeader {
                        codec: VideoCodec::H264,
                        width: 1920,
                        height: 1080,
                    }
                    .encode(&mut hdr);
                    stream.write_all(&hdr).await.unwrap();
                    stream.flush().await.unwrap();
                }
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    drop(stream);
                });
            }
        }
    });

    let adb = AdbClient::new(addr);
    let opts = ScrcpyLaunchOptions {
        server_path: None,
        server_version: EMBEDDED_SCRCPY_VERSION.to_string(),
        display_id: 2,
        require_secondary_display: true,
        display_config: DisplayConfig::default(),
        video_codec: VideoCodec::H264,
        audio_codec: AudioCodec::Opus,
        enable_audio: false,
        stay_awake: true,
        power_on: false,
        scid: 0x0000_abcd,
    };

    let mut streams = launch_scrcpy_session(&adb, "R5CT999DEX", &opts)
        .await
        .expect("scrcpy session should complete dummy-byte handshake");

    let mut meta_buf = [0u8; DEVICE_NAME_LEN];
    streams.video.read_exact(&mut meta_buf).unwrap();
    assert_eq!(
        DeviceMetaHeader::decode(&meta_buf).device_name,
        "Galaxy S26 Ultra"
    );

    let mut hdr_buf = [0u8; VideoStreamHeader::WIRE_LEN];
    streams.video.read_exact(&mut hdr_buf).unwrap();
    let vhdr = VideoStreamHeader::decode(&hdr_buf).unwrap();
    assert_eq!(vhdr.codec, VideoCodec::H264);
    assert_eq!(vhdr.width, 1920);
    assert_eq!(vhdr.height, 1080);

    server_task.abort();
}
