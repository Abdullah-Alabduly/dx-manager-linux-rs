fn main() {
    pkg_config::Config::new()
        .probe("opus")
        .expect("libopus-dev is required (apt install libopus-dev)");
}
