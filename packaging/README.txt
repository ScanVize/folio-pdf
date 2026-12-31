Folio PDF 1.0.3  -  Windows 10 and 11 (64-bit)

GETTING STARTED
  Installer: run FolioPDF-1.0.3-Setup.exe. No administrator rights needed.
  Portable:  Folio.exe runs on its own. Put it anywhere you like.
             On first start it unpacks its PDF engine to
             %LOCALAPPDATA%\FolioPDF.

  The app is not code-signed, so Windows may show "Windows protected your PC".
  Click "More info", then "Run anyway".

  Default app and taskbar (needs the installer, not the portable version):
    Default: Settings > Apps > Default apps > Folio PDF, then set .pdf.
    Taskbar: open Start, type Folio, right-click it > Pin to taskbar.

WHAT IT DOES
  View     Zoom, page thumbnails, search, dark mode, password-protected files.
  Edit     Edit existing text, add text, pictures, highlight, underline,
           strike out, draw, whiteout, move / resize / delete objects.
  Pages    Drag to reorder, rotate, delete, duplicate, extract, insert, crop.
  Sign     Draw, type or import a signature, then click where it goes.
  Convert  PDF to Word, Word to PDF, pictures to PDF, merge, split, compress.
  Share    WhatsApp, email, Gmail, Windows share, copy file, show in folder.

  Shortcuts: Ctrl+O open, Ctrl+S save, Ctrl+Shift+S save as, Ctrl+Z undo,
             Ctrl+Y redo, Ctrl+F find.

NEEDS
  No account, API key or internet connection for editing.
  Word to PDF needs Microsoft Word or the free LibreOffice (libreoffice.org).
  PDF to Word uses Microsoft Word if you have it (better layout), otherwise a
  simpler built-in converter.

SHARING
  WhatsApp and Gmail: Folio copies the file and opens the app. Press Ctrl+V in
  the chat or message to attach it.
  Email: opens your desktop mail app with the file attached, where supported.

GOOD TO KNOW
  - Text is edited line by line (or a paragraph at a time). Text further down
    the page does not move out of the way.
  - Scanned pages are pictures: their text cannot be edited (no OCR).
  - If the original font lacks a letter you type, a similar font is used, and
    the file gets larger.
  - Whiteout covers content but does not remove it from the file. Do not use it
    to hide sensitive information.
  - Signatures are visual signatures, not certificate-based digital signatures.
  - Compressing a password-protected PDF saves an unprotected copy.
  - There is no printing yet.
  - Saved signatures are in %APPDATA%\Folio.

Third-party licenses are in the folio-licenses folder. PDF engine: PDFium.

BUILDING FROM SOURCE
  Install Rust, mingw-w64, NSIS and zip, unpack pdfium-win-x64.tgz from
  github.com/bblanchon/pdfium-binaries, then run:
    rustup target add x86_64-pc-windows-gnu
    PDFIUM_DIR=/path/to/pdfium packaging/package.sh
