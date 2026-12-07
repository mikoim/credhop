# Contributing

## Running the tests

```sh
cargo test
```

The tests run on Linux and Windows. `tests/powershell.rs` completes command
lines in Windows PowerShell 5.1 and PowerShell 7 (`pwsh`) and skips any that
is not installed, except in CI (when `CI` is set), where a missing shell
fails the tests. CI runs the tests on both platforms.

`credhop tray` is built only with the `tray` feature, which supports Linux
only. On Linux, run the tests with and without it:

```sh
cargo test
cargo test --features tray
```

The tests never connect to D-Bus, so they need no desktop.

The GNOME Shell extension in `gnome-extension/` has no automated tests; CI
only checks that its settings schema compiles. Try changes to it on GNOME
Shell 51, as the README shows.

## Recording the demo

The demo GIF in the README (`demo/demo.gif`) is recorded with
[VHS](https://github.com/charmbracelet/vhs) and shrunk with
[gifsicle](https://www.lcdf.org/gifsicle/). Run from the repository root:

```sh
vhs demo/demo.tape
gifsicle -b -O3 --colors 16 --lossy=40 demo/demo.gif
```

The recording runs in a throwaway home directory, and logins are simulated
with dummy credentials by `demo/fake-login.sh`, so your real credentials are
never touched. agy is kept on its token file, so your OS keyring is not
touched either.

The screenshot of the desktop widget (`demo/widget.png`) shows dummy accounts
too. With the widget on, turn off "Run credhop tray" in its preferences, run
`demo/fake-widget.sh`, then take the screenshot within 3 minutes, before the
widget dims. It is taken at 200% scale and cropped to the top-right corner of
the screen.
