fn main() {
    if let Err(err) = echo_pad::run() {
        eprintln!("echo pad: {err}");
        std::process::exit(1);
    }
}
