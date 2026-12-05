# Windows desktop verification

Run from an x64 Developer PowerShell on a native Windows host.
Install the MSVC C++ tools and Windows SDK through Visual Studio, a
native x64 Rust toolchain, and Perl. The release build uses the SDK’s
`fxc.exe` for GPUI and the bundled OneLibrary build uses Perl for OpenSSL.

```powershell
.\scripts\check-windows.ps1 -Launch
```

The script runs the locked workspace tests and builds the release desktop
binary. With `-Launch`, it starts that build with a new temporary catalog.
The script checks PATH and installed Windows SDKs for the shader compiler.
Set `GPUI_FXC_PATH` to specify a different SDK installation.

Open Preparation and load and play a fixture track. Enter Performance
and load two decks, verify the master meter and sound, then record and
play back a short mix. In a test catalog, import a local playlist and
export it to a fresh folder. Verify that the transfer contains
`export.pdb`, `exportLibrary.db`, and the selected audio.
Record the Windows version, Rust toolchain, audio hardware and any
display scaling used for the run.

The current checkout has been tested on macOS. The Windows run is pending
access to a native Windows host.

[Windows Rust requirements](https://doc.rust-lang.org/stable/rustc/platform-support/windows-msvc.html) · [GPUI build source](https://docs.rs/crate/gpui/0.2.2/source/build.rs) · [OpenSSL Windows notes](https://github.com/openssl/openssl/blob/master/NOTES-WINDOWS.md)
