; FragLight installer. Goes into the same folder as earlier versions (%LOCALAPPDATA%\clipforge, which also
; holds the user's data), so installing over an old version keeps settings, archive and history.
; The updater runs it as "setup.exe /S /R": quiet, then start the app again.
;
; makensis /DVERSION=0.23.0 /DSTAGE=<folder with FragLight.exe, parser, sky, pov, ue> /DOUT=<setup.exe> fraglight.nsi

Unicode true
SetCompressor /SOLID lzma
RequestExecutionLevel user

!include "MUI2.nsh"
!include "FileFunc.nsh"
!include "LogicLib.nsh"

!define NAME "FragLight"
!define EXE "FragLight.exe"
; registry key and folder keep the earlier name, so updates land in the same place
!define UNINST "Software\Microsoft\Windows\CurrentVersion\Uninstall\clipforge"
!define PINNED "$APPDATA\Microsoft\Internet Explorer\Quick Launch\User Pinned\TaskBar"

Name "${NAME}"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\clipforge"
; the folder an earlier version was installed to
InstallDirRegKey HKCU "${UNINST}" "InstallLocation"
BrandingText "${NAME} ${VERSION}"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${NAME}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "${NAME} installer"
VIAddVersionKey "LegalCopyright" "BeanDx"

!define MUI_ICON "icon.ico"
!define MUI_UNICON "icon.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\${EXE}"

!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Russian"

Function .onInit
  ; Russian Windows gets a Russian installer
  System::Call 'kernel32::GetUserDefaultUILanguage() i .r0'
  IntOp $0 $0 & 0x3FF
  ${If} $0 = 0x19
    StrCpy $LANGUAGE 1049
  ${EndIf}
FunctionEnd

; Closes the app running from the install folder, whatever its exe is called
Function CloseApp
  ; the updater quits the app on its own, give it a moment
  Sleep 1500
  nsExec::Exec `"$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "Get-Process | Where-Object { $$_.Path -and $$_.Path.StartsWith('$INSTDIR\', 'OrdinalIgnoreCase') } | Stop-Process -Force"`
  Pop $0
  Sleep 500
FunctionEnd

Section "FragLight"
  Call CloseApp
  SetOutPath "$INSTDIR"
  ; resources are replaced as a whole, so nothing stale from older versions is left behind
  RMDir /r "$INSTDIR\parser"
  RMDir /r "$INSTDIR\sky"
  RMDir /r "$INSTDIR\pixel"
  RMDir /r "$INSTDIR\pov"
  RMDir /r "$INSTDIR\ue"
  RMDir /r "$INSTDIR\csgo"
  File "${STAGE}\${EXE}"
  File /r "${STAGE}\parser"
  File /r "${STAGE}\sky"
  File /r "${STAGE}\pixel"
  File /r "${STAGE}\pov"
  File /r "${STAGE}\ue"
  File /r "${STAGE}\csgo"
  ; exes of earlier versions
  Delete "$INSTDIR\app.exe"
  Delete "$INSTDIR\clipforge.exe"

  WriteUninstaller "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "${UNINST}" "DisplayName" "${NAME}"
  WriteRegStr HKCU "${UNINST}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST}" "Publisher" "BeanDx"
  WriteRegStr HKCU "${UNINST}" "InstallLocation" "$\"$INSTDIR$\""
  WriteRegStr HKCU "${UNINST}" "DisplayIcon" "$\"$INSTDIR\${EXE}$\""
  WriteRegStr HKCU "${UNINST}" "UninstallString" "$\"$INSTDIR\uninstall.exe$\""
  WriteRegStr HKCU "${UNINST}" "QuietUninstallString" "$\"$INSTDIR\uninstall.exe$\" /S"
  WriteRegDWORD HKCU "${UNINST}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  WriteRegDWORD HKCU "${UNINST}" "EstimatedSize" $0

  ; Start menu always; the desktop shortcut on a fresh install or if there was one.
  ; Old clipforge shortcuts are replaced by FragLight ones.
  CreateShortCut "$SMPROGRAMS\${NAME}.lnk" "$INSTDIR\${EXE}"
  Delete "$SMPROGRAMS\clipforge.lnk"
  ClearErrors
  ${GetOptions} $CMDLINE "/UPDATE" $0
  ${If} ${Errors}
  ${AndIfNot} ${FileExists} "$INSTDIR\settings.json"
    CreateShortCut "$DESKTOP\${NAME}.lnk" "$INSTDIR\${EXE}"
  ${ElseIf} ${FileExists} "$DESKTOP\clipforge.lnk"
  ${OrIf} ${FileExists} "$DESKTOP\${NAME}.lnk"
    Delete "$DESKTOP\clipforge.lnk"
    CreateShortCut "$DESKTOP\${NAME}.lnk" "$INSTDIR\${EXE}"
  ${EndIf}
  ; a taskbar pin can't be made by a program, so an old pin keeps its file and gets the new target
  ${If} ${FileExists} "${PINNED}\clipforge.lnk"
    CreateShortCut "${PINNED}\clipforge.lnk" "$INSTDIR\${EXE}"
  ${EndIf}
  ${If} ${FileExists} "${PINNED}\${NAME}.lnk"
    CreateShortCut "${PINNED}\${NAME}.lnk" "$INSTDIR\${EXE}"
  ${EndIf}
  System::Call 'shell32::SHChangeNotify(i 0x8000000, i 0, p 0, p 0)'

  ; /R: start the app once installed (the updater asks for it)
  ClearErrors
  ${GetOptions} $CMDLINE "/R" $0
  ${IfNot} ${Errors}
    Exec '"$INSTDIR\${EXE}"'
  ${EndIf}
SectionEnd

Section "Uninstall"
  nsExec::Exec `"$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command "Get-Process | Where-Object { $$_.Path -and $$_.Path.StartsWith('$INSTDIR\', 'OrdinalIgnoreCase') } | Stop-Process -Force"`
  Pop $0
  Sleep 500
  ; the program goes; the user's data (settings, archive, history, downloaded tools) stays
  Delete "$INSTDIR\${EXE}"
  Delete "$INSTDIR\clipforge.exe"
  Delete "$INSTDIR\app.exe"
  RMDir /r "$INSTDIR\parser"
  RMDir /r "$INSTDIR\sky"
  RMDir /r "$INSTDIR\pixel"
  RMDir /r "$INSTDIR\pov"
  RMDir /r "$INSTDIR\ue"
  RMDir /r "$INSTDIR\csgo"
  Delete "$SMPROGRAMS\${NAME}.lnk"
  Delete "$DESKTOP\${NAME}.lnk"
  Delete "${PINNED}\${NAME}.lnk"
  Delete "$SMPROGRAMS\clipforge.lnk"
  Delete "$DESKTOP\clipforge.lnk"
  Delete "${PINNED}\clipforge.lnk"
  DeleteRegKey HKCU "${UNINST}"
  Delete "$INSTDIR\uninstall.exe"
SectionEnd
