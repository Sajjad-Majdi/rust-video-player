; Thin online installer for RPlayer: per-user, no admin, Start menu shortcut, "Open with" entries, uninstaller.
; Default apps are never changed: the app only registers itself in "Open with" and Default Apps.
; On first install (or when libmpv-2.dll is missing/outdated), invokes `RustVideoPlayer.exe --ensure-engine`
; to download and verify the shared video engine package once (~33 MB). Subsequent updates stay ~700 KB.
;
; Standard thin setup (default):
;   makensis /DVERSION=1.1.0 /DSTAGE=<folder> /DOUTFILE=<RPlayer-1.1.0-setup.exe> rvp.nsi
; Optional full offline setup (bundles libmpv-2.dll directly):
;   makensis /DFULL /DVERSION=1.1.0 /DSTAGE=<folder> /DOUTFILE=<setup.exe> rvp.nsi
; Optional test defines:
;   /DAPPID=<custom app id>   /DSKIP_SHELL_REG   /DSKIP_ENGINE
Unicode true
SetCompressor /SOLID lzma
!ifdef FULL
  SetCompressorDictSize 64
!else
  SetCompressorDictSize 8
!endif
RequestExecutionLevel user

!include "MUI2.nsh"
!include "FileFunc.nsh"

!define APPNAME "RPlayer"
!define OLD_APPNAME "Rust Video Player"
!ifndef APPID
  !define APPID "com.sm.videoplayer"
!endif
!define EXE "RustVideoPlayer.exe"
!ifndef VERSION
  !error "VERSION not defined"
!endif

Name "${APPNAME}"
Caption "${APPNAME} ${VERSION} Setup"
BrandingText "${APPNAME} ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\${APPNAME}"
InstallDirRegKey HKCU "Software\${APPID}" "InstallDir"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${APPNAME}"
VIAddVersionKey "FileDescription" "${APPNAME} installer"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "CompanyName" "Sajjad Majdi"
VIAddVersionKey "LegalCopyright" "Copyright (c) 2026 Sajjad Majdi"

!define MUI_ICON "${STAGE}\app.ico"
!define MUI_UNICON "${STAGE}\app.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\${EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Start ${APPNAME}"
!define MUI_FINISHPAGE_NOREBOOTSUPPORT

!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

!define UNINST "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APPID}"

Var IsUpdate
Var WaitPid
Var RunHidden
Var NoRun

Function .onInit
  StrCpy $IsUpdate "0"
  StrCpy $WaitPid ""
  StrCpy $RunHidden "0"
  StrCpy $NoRun "0"

  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/UPDATE" $R1
  IfErrors +2
    StrCpy $IsUpdate "1"

  ClearErrors
  ${GetOptions} $R0 "/PID=" $R2
  IfErrors +2
    StrCpy $WaitPid "$R2"

  ClearErrors
  ${GetOptions} $R0 "/HIDDEN" $R3
  IfErrors +2
    StrCpy $RunHidden "1"

  ; The player was closed by the user: install without starting it again.
  ClearErrors
  ${GetOptions} $R0 "/NORUN" $R4
  IfErrors +2
    StrCpy $NoRun "1"
FunctionEnd

Function .onInstSuccess
  StrCmp $NoRun "1" done
  StrCmp $IsUpdate "1" 0 done
    StrCmp $RunHidden "1" 0 launch_normal
      Exec '"$INSTDIR\${EXE}" --after-update --hidden'
      Goto done
    launch_normal:
      Exec '"$INSTDIR\${EXE}" --after-update'
  done:
FunctionEnd

; Wait up to 10 seconds for the old process PID to exit (never kills any process).
Function WaitForOldPid
  StrCmp $WaitPid "" wait_done
  IntCmp $WaitPid 0 wait_done wait_done
  ; SYNCHRONIZE = 0x00100000
  System::Call 'kernel32::OpenProcess(i 0x00100000, i 0, i $WaitPid) p.r0'
  IntCmp $0 0 wait_done
  System::Call 'kernel32::WaitForSingleObject(p r0, i 10000) i.r1'
  System::Call 'kernel32::CloseHandle(p r0)'
  wait_done:
FunctionEnd

Section "${APPNAME}"
  StrCmp $IsUpdate "1" 0 +2
    Call WaitForOldPid

  SetOutPath "$INSTDIR"

  ; Clean any leftover .old files from a previous in-use update.
  Delete "$INSTDIR\${EXE}.old"
  Delete "$INSTDIR\libmpv-2.dll.old"

  ; Rename an existing (possibly in-use) exe aside so the new binary always lands without prompting.
  IfFileExists "$INSTDIR\${EXE}" 0 +2
    Rename "$INSTDIR\${EXE}" "$INSTDIR\${EXE}.old"
  SetOverwrite on
  File "${STAGE}\${EXE}"
  Delete /REBOOTOK "$INSTDIR\${EXE}.old"

  SetOutPath "$INSTDIR\fonts"
  File "${STAGE}\fonts\Vazirmatn-Medium.ttf"
  File "${STAGE}\fonts\OFL.txt"
  SetOutPath "$INSTDIR"

!ifdef FULL
  IfFileExists "$INSTDIR\libmpv-2.dll" 0 +2
    Rename "$INSTDIR\libmpv-2.dll" "$INSTDIR\libmpv-2.dll.old"
  File "${STAGE}\libmpv-2.dll"
  Delete /REBOOTOK "$INSTDIR\libmpv-2.dll.old"
  File "${STAGE}\LICENSE.GPL-2.0.txt"
  File "${STAGE}\LIBMPV-SOURCE.txt"
!else
!ifndef SKIP_ENGINE
  DetailPrint "Checking video engine..."
  IfSilent engine_silent engine_interactive
  engine_silent:
    ExecWait '"$INSTDIR\${EXE}" --ensure-engine --silent' $0
    Goto engine_check
  engine_interactive:
    ExecWait '"$INSTDIR\${EXE}" --ensure-engine' $0
  engine_check:
    IntCmp $0 0 engine_ok
      SetErrorLevel $0
      Abort "Video engine installation was canceled or failed."
  engine_ok:
!endif
!endif

  WriteUninstaller "$INSTDIR\uninstall.exe"

!ifndef SKIP_SHELL_REG
  ExecWait '"$INSTDIR\${EXE}" --register'
  Delete "$SMPROGRAMS\${OLD_APPNAME}.lnk"
  CreateShortcut "$SMPROGRAMS\${APPNAME}.lnk" "$INSTDIR\${EXE}" "" "$INSTDIR\${EXE}" 0
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!endif

  WriteRegStr HKCU "Software\${APPID}" "InstallDir" "$INSTDIR"

  WriteRegStr HKCU "${UNINST}" "DisplayName" "${APPNAME}"
  WriteRegStr HKCU "${UNINST}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST}" "Publisher" "Sajjad Majdi"
  WriteRegStr HKCU "${UNINST}" "DisplayIcon" "$INSTDIR\${EXE}"
  WriteRegStr HKCU "${UNINST}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINST}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegStr HKCU "${UNINST}" "InstallLocation" "$INSTDIR"
  WriteRegDWORD HKCU "${UNINST}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST}" "NoRepair" 1
SectionEnd

Section "Uninstall"
!ifndef SKIP_SHELL_REG
  ExecWait '"$INSTDIR\${EXE}" --unregister'
  Delete "$SMPROGRAMS\${APPNAME}.lnk"
  Delete "$SMPROGRAMS\${OLD_APPNAME}.lnk"
!endif
  Delete /REBOOTOK "$INSTDIR\${EXE}"
  Delete /REBOOTOK "$INSTDIR\${EXE}.old"
  Delete /REBOOTOK "$INSTDIR\libmpv-2.dll"
  Delete /REBOOTOK "$INSTDIR\libmpv-2.dll.old"
  Delete "$INSTDIR\LICENSE.GPL-2.0.txt"
  Delete "$INSTDIR\LIBMPV-SOURCE.txt"
  Delete "$INSTDIR\fonts\Vazirmatn-Medium.ttf"
  Delete "$INSTDIR\fonts\OFL.txt"
  RMDir "$INSTDIR\fonts"
  Delete "$INSTDIR\uninstall.exe"
  RMDir /REBOOTOK "$INSTDIR"
  DeleteRegKey HKCU "${UNINST}"
  DeleteRegKey HKCU "Software\${APPID}"
!ifndef SKIP_SHELL_REG
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!endif
SectionEnd
