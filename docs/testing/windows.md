# Windows desktop verification

The **Windows desktop** GitHub Actions workflow runs the locked x64 test
suite and release build on Windows Server 2022. A successful run provides a
**Wavebox-windows-x64** artifact. Extract it and open `Wavebox.exe` for the
manual checks below. The artifact also contains the license and source revision.

For a local build, run from an x64 Developer PowerShell on a native Windows host.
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

The available test host was arm64 macOS. Its only registered VirtualBox
guest was Debian Arm64, so the Windows build and manual checks remain
pending. The workflow packages an unsigned portable preview.

[Windows Rust requirements](https://doc.rust-lang.org/stable/rustc/platform-support/windows-msvc.html) · [GPUI build source](https://docs.rs/crate/gpui/0.2.2/source/build.rs) · [OpenSSL Windows notes](https://github.com/openssl/openssl/blob/master/NOTES-WINDOWS.md)
