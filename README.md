# remote-control

Use phones as remotes for your game, over your local network. Players scan a
QR code and tap to join. There is no app to install.

```rust,no_run
use remote_control::{Config, Remote};

let mut host = remote_control::host(Config {
    app_name: "my-game".into(),
    html: "<h1>Tilt me</h1>".into(),
    js: r#"
        addEventListener("deviceorientation", (e) =>
            RemoteControl.sendData({ a: e.alpha, b: e.beta, g: e.gamma }));
    "#.into(),
    ..Default::default()
})?;

println!("{}", host.qr().to_string());

loop {
    // Once per frame: handle everything that has arrived.
    while let Some(remote) = host.try_recv() {
        match remote {
            Remote::Connected(id) => println!("{id} connected"),
            Remote::Disconnected(id) => println!("{id} disconnected"),
            Remote::Left(id) => println!("{id} left"),
            Remote::Event(id, data) => println!("{id}: {data}"),
            _ => {}
        }
    }
    // update and draw your game
    std::thread::sleep(std::time::Duration::from_millis(16));
}
# Ok::<(), remote_control::Error>(())
```

Try it with `cargo run --example terminal`.

## How it works

`host()` starts a small HTTPS server on its own thread. No async runtime is
needed. The QR code points to a page with a "Tap to join" button. After the
tap, the page connects and shows your `Config::html`, `Config::css` and
`Config::js`.

Your script sends messages with one function:

```js
RemoteControl.sendData(data) // -> boolean
```

Strings are sent as they are. Anything else goes through `JSON.stringify`. It
returns `false` and drops the message while the phone is not connected.
Nothing is queued. The library never looks at the messages: they arrive in
your game as `Remote::Event(id, string)`.

`<script>` tags inside `Config::html` do not run. Put scripts in `Config::js`.

Each phone gets a `RemoteId`:

| Event | When |
|---|---|
| `Connected(id)` | The phone joined, or came back with the same ID |
| `Disconnected(id)` | The connection closed, or nothing arrived for 3 s. The phone may come back |
| `Left(id)` | `Config::leave_timeout` passed after `Disconnected`. Final: the ID is never reused |
| `Event(id, data)` | The phone called `RemoteControl.sendData` |

Events for one phone arrive in the order they were sent. `Connected` and
`Disconnected` alternate, and `Left` always follows a `Disconnected`.

Events queue up without limit until you read them, so read all of them every
frame. Dropping the `Host` stops the server and frees the port.

## Good to know

**Reset input on `Disconnected`, not on `Left`.** The library does not know
what your messages mean. If a player disconnects while holding "accelerate",
no "released" message will arrive, and `Left` only comes after
`leave_timeout`.

**Orientation is state, not a series of events.** Read all waiting events each
frame and keep only the newest orientation for each `RemoteId`. Otherwise your
game can fall behind.

**The certificate warning.** Browsers only share motion data with HTTPS pages,
so the library creates its own certificate. Phones show a warning the first
time. The certificate is saved and reused, but a new IP address needs a new
certificate. To avoid the warning, use `Certificate::Pem` with a domain that
points to your local IP address.

**The phone cannot reach the page?** Check that both devices are on the same
network, that it is not a guest network, and that the firewall allows the
port. If the QR code shows a VPN or Docker address, set `Config::address`.

**Orientation values.** `alpha` may start from an arbitrary direction, so offer
a way to recenter. Convert the angles to a quaternion early, because they jump
near vertical.

**iPhones.** Locking the phone or switching apps disconnects it. It reconnects
when the player returns. Reloading the page needs a new tap. Safari does not
support web vibration.
