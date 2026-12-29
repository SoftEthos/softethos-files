# SoftEthos Files

<img src="notes-desktop/ui/icon.png" width="72" alt="SoftEthos Files icon">

**[Download SoftEthos Files 0.5.0-alpha.14](https://github.com/SoftEthos/softethos-files/releases/tag/v0.5.0-alpha.14)** · [CLI and MCP](INTERFACES.md) · [For developers](EXTENDING.md)

An experimental local notebook for text, photos and documents. No account required. The desktop app, command line, and MCP server use the same local notebook.

![SoftEthos Files demonstration with fictional entries](docs/jane-smith.png)

Looking for the simpler text-only release candidate? Try [SoftEthos Notes](https://github.com/SoftEthos/softethos-notes).


**Experimental preview · 0.5.0-alpha.14 · Ubuntu 24.04 / Linux x86-64**

Write it down first. Decide what it means later.

Test with disposable notes and files. Attachments and text share a single notebook. Entries are permanent. To correct something, add another entry. Notebooks are local and **unencrypted**.

## Open your first notebook

Choose one way to run the app. Both builds include the desktop, CLI and MCP server.

- **Installer** — In the download folder, run `sudo apt install ./softethos-files_0.5.0.alpha.14_amd64.deb`. Read the proposed changes. Open **SoftEthos Files** from the app menu.
- **Portable** — Extract the archive somewhere permanent. In that folder run `./register-notebooks` once without sudo for the icon, dock shortcuts and double-click support. Run `./softethos-files`. If you only want to try the app, you may skip registration.

Choose **New Notebook**, select a local folder and type **Long View**. The app adds `.bfiles`. The picker starts in Documents if available, then remembers the last folder you chose for this edition. **Open Notebook** reopens an existing file. Cancelling creates nothing.

1. Type **Jane Smith** and press **Enter**.
2. Click Jane. Type **Paid reserve** and press **Enter**. **Shift+Enter** puts a line break inside an entry.
3. Close the window. Reopen **Long View.bfiles** and search for **reserve** with **Ctrl+K**. Open the result to return to Jane.

Click the path below the notebook name for **Show in Files** or **Copy File Path**. New (**Ctrl+Shift+N**) and Open (**Ctrl+O**) inside a notebook open separate windows. **Ctrl+N** goes home, **Esc** goes back and **Ctrl+R** refreshes entries from other writers. A draft lasts only while the app is open.

## Add a file

Drop a photo into the notebook or click the paperclip. Check its name and size and choose **Add file**. Keep typing while the bytes are saved. The notebook holds its own copy. A confirmed entry is permanent even if an import is cancelled or interrupted. Incomplete transfers cannot be exported. To retry, add the file again.

Import one file at a time, up to **64 MiB**. Click a saved filename to preview JPEG, PNG, GIF, WebP or HEIC/HEIF. The limits are **16 MiB** and **32 megapixels**, with at most 16,384 pixels per side. A top-level image opens from its title. Press **Esc** to close a preview. **Export copy** writes the verified original to an `exports` folder beside the notebook, including files too large to preview. Move an earlier export aside before exporting to the same name again.

HEIC previews use your system’s optional HEVC decoder. On Ubuntu 24.04, install it with `sudo apt install libheif1 libheif-plugin-libde265` and restart the app. The preview is a temporary JPEG of the primary image. Export preserves the original bytes.

## Who added this?

A small date and time appears beneath each entry in your local time. Hover over it for the stored UTC time and entry number.

- **Set name** is optional. Enter a name once or leave it blank for **Unknown**. This app remembers the name for future windows on this computer. Changing it starts a new session in this window and leaves earlier entries alone.
- Turn on **Show provenance** to see the contributor, method and session. Click a name, session, method or date to find matching entries across both levels. The short session label selects the full ID. Try searching within those results.
- A name is a label someone chose. Two people or tools can choose the same name. Hiding the details changes only the display. Anyone with the notebook can read the recorded information.
- The name on an attachment identifies whoever started the import. A different process may have transferred or finished the file. Session filters cover entries, including file reservations. Individual chunks carry no contributor history.

## Your notebooks

The desktop opens a chooser. Each notebook lives in the local file you selected. **New Notebook** and **Open Notebook** can keep several projects open at once. Each app accepts its own format. Renaming a file cannot convert it.

- The portable shortcut `./try-files` opens the chooser. To try an isolated notebook, run `./try-files --trial`. It stores entries in `trial-files/Notes.bfiles` inside that extraction.
- Before moving or replacing a registered portable folder, run `./register-notebooks --remove` in that folder. Do the same before switching to the installer. Register again from the new location for portable use.
- When a notebook has an unsupported format, open it with the application that created it. This build leaves it alone.

## Back up and restore

Use **Copy File Path**. In the examples below, replace the original path with yours and choose an unused backup name on a local disk. For the portable build substitute `./notes` for `softethos-files-cli`.

```sh
softethos-files-cli --db "$HOME/Documents/Long View.bfiles" copy "$HOME/Long View backup.bfiles"
softethos-files-cli --db "$HOME/Long View backup.bfiles" check
```

The copy is a consistent snapshot, even while another writer is active. To restore, use **Open Notebook** to open the verified backup, check Jane and continue in that copy. The original stays separate. Avoid live network and cloud-sync folders. Close all writers before moving a database. Keep any `-wal`, `-shm` or `-journal` companions with the original and use the copy command for a standalone file.

## Help and feedback

Run `softethos-files --version` after installation or `./softethos-files --version` in the portable folder. The portable build requires glibc 2.39 or later, GTK 3 and WebKitGTK 4.1. Registration uses Python 3, desktop-file-utils and shared-mime-info. See [INTERFACES.md](INTERFACES.md) for CLI and MCP examples.

Send feedback to [dev@softethos.com](mailto:dev@softethos.com). Include the app version, Linux distribution and steps to reproduce the issue using fictional examples. Leave out personal information, notebooks, receipts and credentials.

## Credit and license

David Barlow designed and wrote the original PHP and MySQL system for Long View Rentals and directed the AI-assisted Rust and SQLite rebuild.

[SoftEthos](https://github.com/SoftEthos) distributes this project under the [MIT License](LICENSE). A credit or link to [Barlito.com](https://barlito.com/) is welcome and voluntary. Keep the copyright and permission notices as the license specifies. Third-party notices are in `THIRD-PARTY.txt` or the installed `/usr/share/doc/softethos-files/copyright`.
