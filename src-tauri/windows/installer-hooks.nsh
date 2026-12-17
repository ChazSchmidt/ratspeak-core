; Tauri NSIS hooks. The installer's running-app check covers only the main
; executable, so the host it supervises (ratspeakd.exe) and any ratspeakctl.exe
; must stop first or they hold their files open. Only this user's processes:
; another user's run from their own install.

!include LogicLib.nsh

; The page title on the left and the logo on the right, as Windows wizards lay out.
!define MUI_HEADERIMAGE_RIGHT
!define MUI_WELCOMEPAGE_TEXT "Setup will install $(^NameDA) on this computer.$\r$\n$\r$\nClose any open Ratspeak apps, and other apps using your network, before you continue. Your identities and messages are kept.$\r$\n$\r$\n$_CLICK"
!define MUI_CUSTOMFUNCTION_GUIINIT RatspeakPickArt

; MUI2 has loaded the 100% header and extracted modern-wizard.bmp when this runs:
; swap in the art drawn for the display's scale, since NSIS stretches without smoothing.
Function RatspeakPickArt
  System::Call 'user32::GetDC(p 0) p .r1'
  System::Call 'gdi32::GetDeviceCaps(p r1, i 88) i .r0'
  System::Call 'user32::ReleaseDC(p 0, p r1)'
  ${If} $0 >= 192
    File "/oname=$PLUGINSDIR\modern-wizard.bmp" "${__FILEDIR__}\..\resources\windows\nsis-sidebar-200.bmp"
    File "/oname=$PLUGINSDIR\modern-header-dpi.bmp" "${__FILEDIR__}\..\resources\windows\nsis-header-200.bmp"
  ${ElseIf} $0 >= 144
    File "/oname=$PLUGINSDIR\modern-wizard.bmp" "${__FILEDIR__}\..\resources\windows\nsis-sidebar-150.bmp"
    File "/oname=$PLUGINSDIR\modern-header-dpi.bmp" "${__FILEDIR__}\..\resources\windows\nsis-header-150.bmp"
  ${ElseIf} $0 >= 120
    File "/oname=$PLUGINSDIR\modern-wizard.bmp" "${__FILEDIR__}\..\resources\windows\nsis-sidebar-125.bmp"
    File "/oname=$PLUGINSDIR\modern-header-dpi.bmp" "${__FILEDIR__}\..\resources\windows\nsis-header-125.bmp"
  ${Else}
    Return
  ${EndIf}
  SetBrandingImage /IMGID=1046 /RESIZETOFIT "$PLUGINSDIR\modern-header-dpi.bmp"
FunctionEnd

Var RatspeakUser

; $0 is "0" while this user runs IMAGE.
!macro RATSPEAK_RUNNING IMAGE
  nsExec::Exec /TIMEOUT=10000 'cmd /c tasklist /FI "IMAGENAME eq ${IMAGE}" /FI "USERNAME eq $RatspeakUser" /NH | find /I "${IMAGE}"'
  Pop $0
!macroend

!macro RATSPEAK_KILL IMAGE
  nsExec::Exec /TIMEOUT=10000 'taskkill /F /FI "USERNAME eq $RatspeakUser" /IM "${IMAGE}"'
  Pop $0
!macroend

!macro RATSPEAK_STOP_HOST
  ReadEnvStr $RatspeakUser USERNAME
  ; Ratspeak starts this app again 2 s after the host goes, so it ends first.
  !insertmacro RATSPEAK_KILL "ratspeak.exe"
  ${If} ${FileExists} "$INSTDIR\ratspeakctl.exe"
    nsExec::Exec /TIMEOUT=20000 '"$INSTDIR\ratspeakctl.exe" stop'
    Pop $0
  ${EndIf}
  ; A host that did not stop: end the app first, or it would restart it.
  !insertmacro RATSPEAK_RUNNING "ratspeakd.exe"
  ${If} $0 == "0"
    !insertmacro RATSPEAK_KILL "${MAINBINARYNAME}.exe"
    !insertmacro RATSPEAK_KILL "ratspeakd.exe"
  ${EndIf}
  ; A terminal's `ratspeakctl events` holds its file too.
  !insertmacro RATSPEAK_KILL "ratspeakctl.exe"
  ; Windows frees an ended process's files a moment after it goes.
  StrCpy $1 0
  ${Do}
    !insertmacro RATSPEAK_RUNNING "ratspeakd.exe"
    ${If} $0 != "0"
    ${OrIf} $1 >= 10
      ${ExitDo}
    ${EndIf}
    Sleep 300
    IntOp $1 $1 + 1
  ${Loop}
!macroend

!macro NSIS_HOOK_PREINSTALL
  !insertmacro RATSPEAK_STOP_HOST
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; Lets Ratspeak find this app wherever it was installed.
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\App Paths\${MAINBINARYNAME}.exe" "" "$INSTDIR\${MAINBINARYNAME}.exe"
  WriteRegStr SHCTX "Software\Microsoft\Windows\CurrentVersion\App Paths\${MAINBINARYNAME}.exe" "Path" "$INSTDIR"
  ; A tray app: a silent first install makes no Desktop shortcut; an
  ; interactive one offers it on its last page.
  ${If} ${Silent}
  ${AndIf} $UpdateMode <> 1
    !insertmacro IsShortcutTarget "$DESKTOP\${PRODUCTNAME}.lnk" "$INSTDIR\${MAINBINARYNAME}.exe"
    Pop $0
    ${If} $0 = 1
      Delete "$DESKTOP\${PRODUCTNAME}.lnk"
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  !insertmacro RATSPEAK_STOP_HOST
!macroend

; The profile this app's host serves (ratspeak-ipc's DATA_IDENTIFIER, under %APPDATA%).
!define RATSPEAK_PROFILE "$APPDATA\org.ratspeak.desktop"

!macro NSIS_HOOK_POSTUNINSTALL
  ; The delete option (deleteAppData) also deletes identities and messages, as in 1.x;
  ; never on an update. Ratspeak's own uninstaller always keeps them.
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    SetShellVarContext current
    RmDir /r "${RATSPEAK_PROFILE}"
  ${EndIf}
  DeleteRegKey SHCTX "Software\Microsoft\Windows\CurrentVersion\App Paths\${MAINBINARYNAME}.exe"
  ; Start at login's Run value and Windows' record of turning it off.
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${PRODUCTNAME}"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "${PRODUCTNAME}"
!macroend
