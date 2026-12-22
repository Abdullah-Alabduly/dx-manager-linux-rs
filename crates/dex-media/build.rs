use std::env;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=wrapper.h");

    let avcodec = pkg_config::Config::new()
        .probe("libavcodec")
        .expect("libavcodec-dev is required (apt install libavcodec-dev)");
    let avutil = pkg_config::Config::new()
        .probe("libavutil")
        .expect("libavutil-dev is required (apt install libavutil-dev)");

    // Optional libva-drm linkage for hardware render node probing.
    let _ = pkg_config::Config::new().probe("libva-drm");

    let mut builder = bindgen::Builder::default()
        .header("wrapper.h")
        .allowlist_function("avcodec_find_decoder")
        .allowlist_function("avcodec_find_decoder_by_name")
        .allowlist_function("avcodec_alloc_context3")
        .allowlist_function("avcodec_free_context")
        .allowlist_function("avcodec_open2")
        .allowlist_function("avcodec_send_packet")
        .allowlist_function("avcodec_receive_frame")
        .allowlist_function("avcodec_flush_buffers")
        .allowlist_function("av_packet_alloc")
        .allowlist_function("av_packet_free")
        .allowlist_function("av_packet_unref")
        .allowlist_function("av_frame_alloc")
        .allowlist_function("av_frame_free")
        .allowlist_function("av_frame_unref")
        .allowlist_function("av_frame_ref")
        .allowlist_function("av_hwdevice_ctx_create")
        .allowlist_function("av_hwframe_transfer_data")
        .allowlist_function("av_hwframe_map")
        .allowlist_function("av_buffer_ref")
        .allowlist_function("av_buffer_unref")
        .allowlist_function("av_log_set_level")
        .allowlist_function("av_strerror")
        .allowlist_type("AVCodec")
        .allowlist_type("AVCodecContext")
        .allowlist_type("AVCodecID")
        .allowlist_type("AVPacket")
        .allowlist_type("AVFrame")
        .allowlist_type("AVPixelFormat")
        .allowlist_type("AVHWDeviceType")
        .allowlist_type("AVBufferRef")
        .allowlist_type("AVDRMFrameDescriptor")
        .allowlist_var("AV_LOG_.*")
        .allowlist_var("AV_PKT_FLAG_.*")
        .allowlist_var("AV_CODEC_FLAG_.*")
        .allowlist_var("AV_HWFRAME_MAP_.*")
        .allowlist_var("AVERROR_EOF")
        .derive_default(false)
        .layout_tests(false);

    for path in avcodec
        .include_paths
        .iter()
        .chain(avutil.include_paths.iter())
    {
        builder = builder.clang_arg(format!("-I{}", path.display()));
    }

    let bindings = builder
        .generate()
        .expect("Unable to generate FFmpeg libavcodec/libavutil bindings");

    let out_path = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR set by cargo"));
    bindings
        .write_to_file(out_path.join("ffmpeg_bindings.rs"))
        .expect("Couldn't write ffmpeg_bindings.rs");
}
