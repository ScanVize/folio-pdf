; Folio PDF installer. Built by packaging/package.sh.
Unicode true
!include "MUI2.nsh"

!define APP "Folio PDF"
!define VERSION "1.0.2"
!define UNKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP}"

Name "${APP}"
OutFile "${DIST}\FolioPDF-${VERSION}-Setup.exe"
InstallDir "$LOCALAPPDATA\Programs\${APP}"
InstallDirRegKey HKCU "Software\${APP}" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define MUI_ICON "${ROOT}/assets/icon.ico"
!define MUI_UNICON "${ROOT}/assets/icon.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\Folio.exe"

!insertmacro MUI_PAGE_COMPONENTS
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "${APP}" SecApp
  SectionIn RO
  SetOutPath "$INSTDIR\folio-licenses"
  File "${STAGE}/folio-licenses/*.*"
  SetOutPath "$INSTDIR"
  File "${STAGE}/Folio.exe"
  Delete "$INSTDIR\pdfium.dll" ; left by 1.0.0; the engine is now inside Folio.exe
  File "${STAGE}/README.txt"
  CreateShortcut "$SMPROGRAMS\${APP}.lnk" "$INSTDIR\Folio.exe"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  WriteRegStr HKCU "Software\${APP}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNKEY}" "DisplayName" "${APP}"
  WriteRegStr HKCU "${UNKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNKEY}" "DisplayIcon" "$INSTDIR\Folio.exe"
  WriteRegStr HKCU "${UNKEY}" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "${UNKEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNKEY}" "NoRepair" 1

  ; Offer Folio in the "Open with" list for PDFs. Windows leaves the choice of default to you.
  WriteRegStr HKCU "Software\Classes\FolioPDF.Document" "" "PDF document"
  WriteRegStr HKCU "Software\Classes\FolioPDF.Document\DefaultIcon" "" "$INSTDIR\Folio.exe,0"
  WriteRegStr HKCU "Software\Classes\FolioPDF.Document\shell\open\command" "" '"$INSTDIR\Folio.exe" "%1"'
  WriteRegStr HKCU "Software\Classes\.pdf\OpenWithProgids" "FolioPDF.Document" ""
  System::Call 'shell32::SHChangeNotify(i 0x8000000, i 0, p 0, p 0)'
SectionEnd

Section "Desktop shortcut" SecDesktop
  CreateShortcut "$DESKTOP\${APP}.lnk" "$INSTDIR\Folio.exe"
SectionEnd

; Removes only what was installed. Saved signatures in %APPDATA%\Folio are kept.
Section "Uninstall"
  Delete "$INSTDIR\Folio.exe"
  Delete "$INSTDIR\pdfium.dll"
  Delete "$INSTDIR\README.txt"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\folio-licenses"
  RMDir /r "$LOCALAPPDATA\FolioPDF" ; the engine Folio.exe unpacks on first start
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${APP}.lnk"
  Delete "$DESKTOP\${APP}.lnk"
  DeleteRegValue HKCU "Software\Classes\.pdf\OpenWithProgids" "FolioPDF.Document"
  DeleteRegKey HKCU "Software\Classes\FolioPDF.Document"
  DeleteRegKey HKCU "${UNKEY}"
  DeleteRegKey HKCU "Software\${APP}"
  System::Call 'shell32::SHChangeNotify(i 0x8000000, i 0, p 0, p 0)'
SectionEnd
