# SoftEthos Files 0.5.0-alpha.14

**Linux x86-64 · Experimental alpha · December 29, 2026**

Experimental attachment preview. Use a disposable notebook for testing. A file can be up to 64 MiB. Image previews have a 32 MP limit. HEIC previews need a system decoder. Export returns the original file. The artificial receipt shown below is included in [tests/sample.heic](tests/sample.heic).

![Jane Smith in SoftEthos Files](docs/jane-smith.png)

## Candidate scope

- The normal view shows local date and time under every entry. Set a name once or leave it blank for **Unknown**. **Show provenance** reveals contributor, method and session. Click a detail or the date to filter.
- One immutable session supplies the contributor label and method for all its entries. The desktop, CLI and MCP return the same note fields. The desktop remembers the chosen name locally. It starts a new session when the name changes.
- New notebooks use schema 6. Unsupported versions are refused. Keep earlier test files with the program that created them. See [backup instructions](README.md#back-up-and-restore).
- Linux uses `softethos-files` for installed applications and `softethos-files-portable` for portable registrations. Use one installation method. See [getting started](README.md).
- Files credits the session that started the attachment. Completion or cancellation has its own event. There is no per-chunk attribution.

The project uses the [MIT License](LICENSE). See [third-party notices](THIRD-PARTY.txt).

[Welcome window](docs/welcome.png) · [GNOME menu](docs/gnome.png) · [Terminal and MCP](INTERFACES.md) · [Designing an extension](EXTENDING.md) · [Build and test](AGENTS.md)

## Try it

Create a local notebook, enter **Jane Smith**, then open Jane and enter **Paid reserve**. Quit, reopen that notebook, search for **reserve** and open the result. You should land on Jane with the matching entry highlighted.

Send feedback to [dev@softethos.com](mailto:dev@softethos.com). Include the app version, Linux distribution and steps to reproduce the issue using fictional examples. Leave out personal information, notebooks, receipts and credentials.
