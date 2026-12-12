; Installer for Rust Video Player: per-user, no admin, Start menu shortcut, "Open with" entries, uninstaller.
; Default apps are never changed: the app only appears in "Open with".
;
; Full setup:
;   makensis /DVERSION=1.0.0 /DSTAGE=<folder> /DOUTFILE=<setup.exe> rvp.nsi
; Small update (exe + uninstaller only, refuses with exit code 3 if libmpv-2.dll is missing):
;   makensis /DSMALL /DVERSION=1.0.0 /DSTAGE=<folder> /DOUTFILE=<update.exe> rvp.nsi
; Optional test defines:
;   /DAPPID=<custom app id>   /DSKIP_SHELL_REG
Unicode true
SetCompressor /SOLID lzma
!ifdef SMALL
  SetCompressorDictSize 8
!else
  SetCompressorDictSize 64
!endif
RequestExecutionLevel user

!include "MUI2.nsh"
!include "FileFunc.nsh"

!define APPNAME "Rust Video Player"
!ifndef APPID
  !define APPID "com.sm.videoplayer"
!endif
!define EXE "RustVideoPlayer.exe"
!ifndef VERSION
  !error "VERSION not defined"
!endif

Name "${APPNAME}"
!ifdef SMALL
  Caption "${APPNAME} ${VERSION} Update"
!else
  Caption "${APPNAME} ${VERSION} Setup"
!endif
BrandingText "${APPNAME} ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\${APPNAME}"
InstallDirRegKey HKCU "Software\${APPID}" "InstallDir"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${APPNAME}"
!ifdef SMALL
  VIAddVersionKey "FileDescription" "${APPNAME} update"
!else
  VIAddVersionKey "FileDescription" "${APPNAME} installer"
!endif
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

!ifdef SMALL
  ; Small update requires an existing install with libmpv-2.dll in place.
  IfFileExists "$INSTDIR\libmpv-2.dll" small_ok
    SetErrorLevel 3
    IfSilent +2
      MessageBox MB_OK|MB_ICONSTOP "Rust Video Player is not installed in this folder (libmpv-2.dll is missing). Please run the full installer."
    Abort
  small_ok:
!endif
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

!ifndef SMALL
; Compare two files byte-for-byte. Input on stack: path2 (top), path1. Output on stack: "1" if equal, "0" if different.
Function FilesEqual
  Exch $R1 ; path2
  Exch
  Exch $R0 ; path1
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  Push $6
  Push $7
  Push $8
  Push $9

  StrCpy $9 "0" ; result = different
  StrCpy $0 "-1"
  StrCpy $1 "-1"
  StrCpy $4 "0"
  StrCpy $5 "0"

  ; GENERIC_READ=0x80000000, FILE_SHARE_READ|WRITE|DELETE=7, OPEN_EXISTING=3, FILE_FLAG_SEQUENTIAL_SCAN=0x08000000
  System::Call 'kernel32::CreateFileW(t R0, i 0x80000000, i 7, p 0, i 3, i 0x08000000, p 0) p.r0'
  IntCmp $0 -1 fe_cleanup
  System::Call 'kernel32::CreateFileW(t R1, i 0x80000000, i 7, p 0, i 3, i 0x08000000, p 0) p.r1'
  IntCmp $1 -1 fe_cleanup

  System::Call 'kernel32::GetFileSizeEx(p r0, *l.r2) i.r6'
  IntCmp $6 0 fe_cleanup
  System::Call 'kernel32::GetFileSizeEx(p r1, *l.r3) i.r6'
  IntCmp $6 0 fe_cleanup
  StrCmp $2 $3 0 fe_cleanup

  System::Alloc 1048576
  Pop $4
  IntCmp $4 0 fe_cleanup
  System::Alloc 1048576
  Pop $5
  IntCmp $5 0 fe_cleanup

  fe_loop:
    System::Call 'kernel32::ReadFile(p r0, p r4, i 1048576, *i.r6, p 0) i.r8'
    IntCmp $8 0 fe_cleanup
    System::Call 'kernel32::ReadFile(p r1, p r5, i 1048576, *i.r7, p 0) i.r8'
    IntCmp $8 0 fe_cleanup
    IntCmp $6 $7 0 fe_cleanup fe_cleanup
    IntCmp $6 0 fe_same
    System::Call 'msvcrt::memcmp(p r4, p r5, i r6) i.r8 ? c'
    IntCmp $8 0 fe_loop fe_cleanup fe_cleanup

  fe_same:
    StrCpy $9 "1"

  fe_cleanup:
    IntCmp $4 0 +2
      System::Free $4
    IntCmp $5 0 +2
      System::Free $5
    IntCmp $0 -1 +2
      System::Call 'kernel32::CloseHandle(p r0)'
    IntCmp $1 -1 +2
      System::Call 'kernel32::CloseHandle(p r1)'

  StrCpy $R0 $9
  Pop $9
  Pop $8
  Pop $7
  Pop $6
  Pop $5
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
  Pop $R1
  Exch $R0
FunctionEnd
!endif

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

!ifndef SMALL
  ; Only rename/replace libmpv-2.dll when missing or different from the installed copy.
  IfFileExists "$INSTDIR\libmpv-2.dll" check_dll
    File "${STAGE}\libmpv-2.dll"
    Goto dll_done
  check_dll:
    Delete "$INSTDIR\libmpv-2.dll.new"
    File "/oname=libmpv-2.dll.new" "${STAGE}\libmpv-2.dll"
    Push "$INSTDIR\libmpv-2.dll"
    Push "$INSTDIR\libmpv-2.dll.new"
    Call FilesEqual
    Pop $0
    StrCmp $0 "1" dll_same
      Rename "$INSTDIR\libmpv-2.dll" "$INSTDIR\libmpv-2.dll.old"
      Rename "$INSTDIR\libmpv-2.dll.new" "$INSTDIR\libmpv-2.dll"
      Delete /REBOOTOK "$INSTDIR\libmpv-2.dll.old"
      Goto dll_done
    dll_same:
      Delete "$INSTDIR\libmpv-2.dll.new"
  dll_done:

  File "${STAGE}\LICENSE.GPL-2.0.txt"
  File "${STAGE}\LIBMPV-SOURCE.txt"
  SetOutPath "$INSTDIR\fonts"
  File "${STAGE}\fonts\Vazirmatn-Medium.ttf"
  File "${STAGE}\fonts\OFL.txt"
  SetOutPath "$INSTDIR"
!endif

  WriteUninstaller "$INSTDIR\uninstall.exe"

!ifndef SKIP_SHELL_REG
  StrCmp $IsUpdate "1" skip_reg
    ExecWait '"$INSTDIR\${EXE}" --register'
    CreateShortcut "$SMPROGRAMS\${APPNAME}.lnk" "$INSTDIR\${EXE}" "" "$INSTDIR\${EXE}" 0
    System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
  skip_reg:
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
