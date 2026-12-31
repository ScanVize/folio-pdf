# Folio PDF

A lightweight PDF viewer and editor for Windows 10 and 11 (64-bit), written in Rust.

## Features

| Area    | What you can do |
|---------|-----------------|
| View    | Zoom, page thumbnails, search, dark mode, password-protected files |
| Edit    | Edit existing text, add text and pictures, highlight, underline, strike out, draw, whiteout, move / resize / delete objects |
| Pages   | Drag to reorder, rotate, delete, duplicate, extract, insert, crop |
| Sign    | Draw, type or import a signature, then click where it goes |
| Convert | PDF to Word, Word to PDF, pictures to PDF, merge, split, compress |
| Share   | WhatsApp, email, Gmail, Windows share, copy file, show in folder |

Shortcuts: `Ctrl+O` open, `Ctrl+S` save, `Ctrl+Shift+S` save as, `Ctrl+Z` undo, `Ctrl+Y` redo, `Ctrl+F` find.

## Requirements

- No account, API key or internet connection is needed for editing.
- Word to PDF needs Microsoft Word or the free [LibreOffice](https://www.libreoffice.org).
- PDF to Word uses Microsoft Word if installed, otherwise a simpler built-in converter.

## Building

The Windows app is cross-compiled from Linux. You need:

- [Rust](https://rustup.rs), mingw-w64, NSIS and zip
- `pdfium-win-x64.tgz` from [pdfium-binaries](https://github.com/bblanchon/pdfium-binaries/releases), unpacked into its own folder (built and tested with build 8244)

```bash
rustup target add x86_64-pc-windows-gnu
```

```bash
PDFIUM_DIR=/path/to/pdfium packaging/package.sh
```

This writes the installer, a portable zip and a source zip to `dist/`. PDFium is built into `Folio.exe`, which unpacks it to `%LOCALAPPDATA%\FolioPDF` on first start. A plain `cargo build` without `PDFIUM_DIR` loads `pdfium.dll` from the folder of the executable instead.

## Tests

The engine tests need a PDFium library for your system (for Linux, `pdfium-linux-x64.tgz`) and LibreOffice:

```bash
FOLIO_PDFIUM=/path/to/libpdfium.so cargo test --test engine
```

## Layout

- `src/` – PDF engine: PDFium bindings, editing, conversion, compression, sharing
- `src/ui/` – interface (egui)
- `packaging/` – installer script, packaging script and the README shipped with the app

## Limitations

- Text is edited line by line or a paragraph at a time; content further down the page does not move.
- Scanned pages have no editable text (no OCR).
- If the original font lacks a character you type, a similar font is embedded and the file grows.
- Whiteout covers content but does not remove it. Do not use it to hide sensitive information.
- Signatures are visual, not certificate-based digital signatures.
- Compressing a password-protected PDF saves an unprotected copy.
- No printing.
- WhatsApp and Gmail sharing copies the file; press `Ctrl+V` to attach it.

The app has been tested under Wine and on Linux, not yet on a real Windows PC. Email, the Windows share sheet and Microsoft Word conversion are unverified.
