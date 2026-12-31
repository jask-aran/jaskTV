; The installer for Windows, made by tools/win-setup.sh: for the person who runs it, so Windows asks for no password. The app
; updates itself afterwards (updates.rs), in the same folder. What it keeps (AppData\Roaming\jaskTV) is left alone, also when it
; is removed: films saved for later are in there.
Unicode true
SetCompressor /SOLID lzma
ManifestDPIAware true
RequestExecutionLevel user
!include MUI2.nsh
!include LogicLib.nsh
!include FileFunc.nsh
!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\app.jasktv.desktop"

Name "zedTV"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\zedTV"
InstallDirRegKey HKCU "${KEY}" "InstallLocation"
BrandingText "zedTV ${VERSION}"
VIProductVersion "${NUMBERS}"
VIAddVersionKey ProductName "zedTV"
VIAddVersionKey FileDescription "zedTV Setup"
VIAddVersionKey CompanyName "zedTV"
VIAddVersionKey LegalCopyright "zedTV"
VIAddVersionKey FileVersion "${VERSION}"
VIAddVersionKey ProductVersion "${VERSION}"

!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_FINISHPAGE_NOAUTOCLOSE
!define MUI_FINISHPAGE_RUN "$INSTDIR\zedTV.exe"
!define MUI_FINISHPAGE_SHOWREADME
!define MUI_FINISHPAGE_SHOWREADME_TEXT "$(DESKTOP)"
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION OnDesktop
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Spanish"
!insertmacro MUI_LANGUAGE "French"
!insertmacro MUI_LANGUAGE "German"
!insertmacro MUI_LANGUAGE "PortugueseBR"

LangString DESKTOP ${LANG_ENGLISH} "Put zedTV on the desktop"
LangString DESKTOP ${LANG_SPANISH} "Poner zedTV en el escritorio"
LangString DESKTOP ${LANG_FRENCH} "Placer zedTV sur le bureau"
LangString DESKTOP ${LANG_GERMAN} "zedTV auf den Desktop legen"
LangString DESKTOP ${LANG_PORTUGUESEBR} "Colocar o zedTV na área de trabalho"
LangString OPEN ${LANG_ENGLISH} "zedTV is running. Close it and go on?"
LangString OPEN ${LANG_SPANISH} "zedTV está abierto. ¿Cerrarlo y continuar?"
LangString OPEN ${LANG_FRENCH} "zedTV est ouvert. Le fermer et continuer ?"
LangString OPEN ${LANG_GERMAN} "zedTV läuft noch. Beenden und fortfahren?"
LangString OPEN ${LANG_PORTUGUESEBR} "O zedTV está aberto. Fechar e continuar?"

Function OnDesktop
  CreateShortcut "$DESKTOP\zedTV.lnk" "$INSTDIR\zedTV.exe"
FunctionEnd

; A program that runs can't be written to. Only this person's own is closed.
!macro Close un
Function ${un}CloseApp
  ${If} ${FileExists} "$INSTDIR\zedTV.exe"
    ClearErrors
    FileOpen $0 "$INSTDIR\zedTV.exe" a
    ${If} ${Errors}
      MessageBox MB_OKCANCEL|MB_ICONQUESTION "$(OPEN)" /SD IDOK IDOK +2
      Abort
      nsExec::Exec 'taskkill /F /T /IM zedTV.exe /FI "USERNAME eq $USERNAME"'
      Pop $0
      Sleep 1500
    ${Else}
      FileClose $0
    ${EndIf}
  ${EndIf}
FunctionEnd
!macroend
Var USERNAME
!insertmacro Close ""
!insertmacro Close "un."

Section
  ReadEnvStr $USERNAME USERNAME
  Call CloseApp
  SetOutPath "$INSTDIR"
  File "${FILES}/*.*"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\zedTV.lnk" "$INSTDIR\zedTV.exe"
  WriteRegStr HKCU "${KEY}" "DisplayName" "zedTV"
  WriteRegStr HKCU "${KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${KEY}" "DisplayIcon" "$INSTDIR\zedTV.exe"
  WriteRegStr HKCU "${KEY}" "Publisher" "zedTV"
  WriteRegStr HKCU "${KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegStr HKCU "${KEY}" "URLInfoAbout" "https://zedtv.jask-aran.com"
  WriteRegDWORD HKCU "${KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K /G=0" $0 $1 $2
  WriteRegDWORD HKCU "${KEY}" "EstimatedSize" $0
SectionEnd

Section Uninstall
  ReadEnvStr $USERNAME USERNAME
  Call un.CloseApp
  ; By name, never the folder with all that's in it: it may be one somebody keeps other things in.
  Delete "$INSTDIR\zedTV.exe"
  Delete "$INSTDIR\zedTV.dll"
  Delete "$INSTDIR\av*-*.dll"
  Delete "$INSTDIR\sw*-*.dll"
  Delete "$INSTDIR\*.dll.old"
  Delete "$INSTDIR\*.exe.old"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\zedTV.lnk"
  Delete "$DESKTOP\zedTV.lnk"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "app.jasktv.desktop"
  DeleteRegKey HKCU "${KEY}"
SectionEnd
