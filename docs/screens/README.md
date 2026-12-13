# Desktop screens

Drawn off screen by `desktop-views/examples/screens.rs` from testkit's fake core, the same
scenes `desktop-views/tests/screens.rs` checks. To draw every screen in light and dark:

```sh
cargo run -p desktop-views --features test-support,hot-ui --example screens -- target/screens
```
