//! Prints the QR code, then every event from the phones.
//!
//! ```sh
//! cargo run --example terminal
//! ```

use std::time::Duration;

use remote_control::{Config, Remote, host};

fn main() -> Result<(), remote_control::Error> {
    let mut host = host(Config {
        html: r#"<p id="status">Tilt me</p>"#.into(),
        css: "body { font: 2rem system-ui, sans-serif; text-align: center; margin-top: 30vh; }"
            .into(),
        js: r#"
            const status = document.getElementById("status");
            addEventListener("deviceorientation", (e) => {
                const sent = RemoteControl.sendData({ a: e.alpha, b: e.beta, g: e.gamma });
                status.textContent = sent ? `β ${e.beta?.toFixed(0)}  γ ${e.gamma?.toFixed(0)}` : "…";
            });
            addEventListener("pointerdown", () => RemoteControl.sendData("tap"));
        "#
        .into(),
        ..Default::default()
    })?;

    println!("{}", host.qr().to_string());
    println!("Scan the code or open {}", host.url());

    loop {
        while let Some(remote) = host.try_recv() {
            match remote {
                Remote::Connected(id) => println!("{id} connected"),
                Remote::Disconnected(id) => println!("{id} disconnected"),
                Remote::Left(id) => println!("{id} left"),
                Remote::Event(id, data) => println!("{id}: {data}"),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(16));
    }
}
