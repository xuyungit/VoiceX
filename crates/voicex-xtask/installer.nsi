Unicode true
RequestExecutionLevel user
Name "VoiceX"
OutFile "${OUTPUT}"
Icon "${ICON}"
UninstallIcon "${ICON}"
SetCompressor /SOLID lzma
InstallDir "$LOCALAPPDATA\VoiceX"
InstallDirRegKey HKCU "Software\VoiceX\VoiceX" ""
VIProductVersion "${PRODUCT_VERSION}"
VIFileVersion "${PRODUCT_VERSION}"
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
  ClearErrors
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

!macro CheckErrors
  ${If} ${Errors}
    ; /P suppresses NSIS dialogs. A failed interactive update must still be visible.
    ${If} $restart == "1"
      System::Call 'user32::MessageBoxW(p 0, w "VoiceX could not finish updating. Close VoiceX and try again.", w "VoiceX", i 0x10)'
    ${Else}
      MessageBox MB_OK|MB_ICONSTOP "VoiceX setup could not complete the operation. Close VoiceX and try again." /SD IDOK
    ${EndIf}
    SetErrorLevel 1
    Quit
  ${EndIf}
!macroend

; Wait for the destination executables to be unmapped before writing any files.
!macro WaitForFile file
  StrCpy $8 150
  ${Do}
    ${IfNot} ${FileExists} "$INSTDIR\${file}"
      ${ExitDo}
    ${EndIf}
    System::Call 'kernel32::CreateFileW(w "$INSTDIR\${file}", i 0x40000000, i 7, p 0, i 3, i 0, p 0) p.r9'
    ${If} $9 != -1
      System::Call 'kernel32::CloseHandle(p r9)'
      ${ExitDo}
    ${EndIf}
    IntOp $8 $8 - 1
    ${If} $8 == 0
      SetErrors
      !insertmacro CheckErrors
    ${EndIf}
    Sleep 100
  ${Loop}
!macroend

!macro WaitForVoiceX
  !insertmacro WaitForFile "VoiceX.exe"
  !insertmacro WaitForFile "voicex-tts.exe"
  !insertmacro WaitForFile "transcribe-cpp\transcribe.dll"
  ClearErrors
!macroend

Section "VoiceX"
  ${If} $verify == "1"
    InitPluginsDir
    StrCpy $INSTDIR "$PLUGINSDIR\VoiceX"
  ${EndIf}
  !insertmacro WaitForVoiceX
  ${If} ${FileExists} "$INSTDIR\VoiceX.exe"
  ${AndIf} ${FileExists} "$INSTDIR\transcribe-cpp\contract.json"
    Delete "$INSTDIR\transcribe-cpp\contract.json"
    !insertmacro CheckErrors
  ${EndIf}
  SetOutPath "$INSTDIR"
  !insertmacro CheckErrors
  ClearErrors
  SetOverwrite on
  File /r "${PAYLOAD}\*"
  !insertmacro CheckErrors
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
  WriteRegStr HKCU "${UNINSTALL}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINSTALL}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINSTALL}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL}" "NoRepair" 1
  CreateShortcut "$SMPROGRAMS\VoiceX.lnk" "$INSTDIR\VoiceX.exe"
  !insertmacro CheckErrors
  WriteRegStr HKCU "${UNINSTALL}" "DisplayVersion" "${VERSION}"
  !insertmacro CheckErrors
  System::Call 'shell32::SHChangeNotify(i 0x00002000, i 0x0005, w "$INSTDIR\VoiceX.exe", p 0)'
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0x1000, p 0, p 0)'
  ${If} $restart == "1"
    Exec '"$INSTDIR\VoiceX.exe" --restart'
    !insertmacro CheckErrors
  ${EndIf}
SectionEnd

Section "Uninstall"
  !insertmacro WaitForVoiceX
  Delete "$INSTDIR\transcribe-cpp\contract.json"
  !insertmacro CheckErrors
  !include "${FILES}"
  ReadRegStr $0 HKCU "Software\VoiceX\VoiceX" ""
  ${If} $0 == "$INSTDIR"
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "VoiceX"
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "VoiceX"
    Delete "$SMPROGRAMS\VoiceX.lnk"
    DeleteRegKey HKCU "${UNINSTALL}"
    DeleteRegKey HKCU "Software\VoiceX\VoiceX"
  ${EndIf}
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
SectionEnd
