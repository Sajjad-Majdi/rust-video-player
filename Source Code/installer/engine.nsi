; Standalone engine package for RPlayer (libmpv-2.dll + GPL licence + source note).
; Built once per libmpv version and downloaded on first install by RPlayer's thin setup.
;
; Usage:
;   makensis /DSTAGE=<folder> /DOUTFILE=<rvp-engine-YYYYMMDD.exe> engine.nsi
; Silent extract:
;   rvp-engine-YYYYMMDD.exe /S /D=<install_dir>
Unicode true
SetCompressor /SOLID lzma
SetCompressorDictSize 64
RequestExecutionLevel user
SilentInstall silent
AutoCloseWindow true

Name "RPlayer Engine"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\RPlayer"

Section "Engine"
  SetOutPath "$INSTDIR"
  Delete "$INSTDIR\libmpv-2.dll.old"
  IfFileExists "$INSTDIR\libmpv-2.dll" 0 +2
    Rename "$INSTDIR\libmpv-2.dll" "$INSTDIR\libmpv-2.dll.old"
  SetOverwrite on
  File "${STAGE}\libmpv-2.dll"
  Delete /REBOOTOK "$INSTDIR\libmpv-2.dll.old"
  File "${STAGE}\LICENSE.GPL-2.0.txt"
  File "${STAGE}\LIBMPV-SOURCE.txt"
SectionEnd
