Unicode true
RequestExecutionLevel user
Name "VoiceX"
OutFile "${OUTPUT}"
Icon "${ICON}"
UninstallIcon "${ICON}"
SetCompressor /SOLID lzma
InstallDir "$LOCALAPPDATA\VoiceX"
InstallDirRegKey HKCU "Software\VoiceX\VoiceX" ""
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "VoiceX"
VIAddVersionKey "FileDescription" "VoiceX Setup"
VIAddVersionKey "LegalCopyright" "VoiceX contributors"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"
!define UNINSTALL "Software\Microsoft\Windows\CurrentVersion\Uninstall\VoiceX"

!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "SimpChinese"

Var verify
Var restart

Function .onInit
  ${GetParameters} $0
  ${If} $0 == "/VERIFYONLY"
    StrCpy $verify "1"
    SetSilent silent
    Return
  ${EndIf}
  ${GetOptions} $0 "/R" $1
  ${IfNot} ${Errors}
    StrCpy $restart "1"
  ${EndIf}
  ${GetOptions} $0 "/P" $1
  ${IfNot} ${Errors}
    SetSilent silent
  ${EndIf}
FunctionEnd

Section "VoiceX"
  ${If} $verify == "1"
    InitPluginsDir
    StrCpy $INSTDIR "$PLUGINSDIR\VoiceX"
  ${EndIf}
  SetOutPath "$INSTDIR"
  SetOverwrite on
  File /r "${PAYLOAD}\*"
  ${If} $verify == "1"
    ClearErrors
    ExecWait '"$INSTDIR\VoiceX.exe" --check-package' $0
    ${If} ${Errors}
      SetErrorLevel 1
    ${Else}
      SetErrorLevel $0
    ${EndIf}
    Quit
  ${EndIf}
  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "Software\VoiceX\VoiceX" "" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayName" "VoiceX"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayIcon" "$INSTDIR\VoiceX.exe"
  WriteRegStr HKCU "${UNINSTALL}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL}" "InstallLocation" '"$INSTDIR"'
  WriteRegStr HKCU "${UNINSTALL}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL}" "NoRepair" 1
  CreateShortcut "$SMPROGRAMS\VoiceX.lnk" "$INSTDIR\VoiceX.exe"
  ${If} $restart == "1"
    Exec '"$INSTDIR\VoiceX.exe" --restart'
  ${EndIf}
SectionEnd

Section "Uninstall"
  !include "${FILES}"
  RMDir "$INSTDIR\transcribe-cpp"
  Delete "$SMPROGRAMS\VoiceX.lnk"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "${UNINSTALL}"
  DeleteRegKey HKCU "Software\VoiceX\VoiceX"
SectionEnd
