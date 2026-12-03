; Display Cast installer hooks (Tauri NSIS bundler).
; Mirroring needs the TV to reach the bundled sender's timing and event ports.

; Each name can be defined before this file is included, so a test build never touches a real install's
; firewall rules or saved pairings.
!ifndef OAP_FW_SENDER_RULE
  !define OAP_FW_SENDER_RULE "DeskCast mirror sender"
!endif
!ifndef OAP_CREDENTIAL_PREFIXES
  !define OAP_CREDENTIAL_PREFIXES "deskcast-cast: deskcast:"
!endif

; An upgrade never deletes settings or pairings, and never offers to. A standalone uninstall always re-runs
; itself from %TEMP% first; a setup runs it in place (from $INSTDIR, with _?=), without /UPDATE or /P, both
; for another version's "uninstall before installing" (an upgrade or downgrade) and for the same version's
; explicit Uninstall choice (a removal, which keeps the box). In place, uninstall-context.ps1 tells the two
; apart by the launching setup's version; unknown counts as an upgrade. On an upgrade, or with /UPDATE, the
; uninstaller goes passive, which makes Tauri skip the confirm page that holds the "Also delete my settings
; and saved pairings" box, and NSIS_HOOK_PREUNINSTALL forces the box's state off as well.
; Tauri declares $UpdateMode and $PassiveMode after including this file, so the function is a macro that
; English.nsh (included after them) inserts.
Var OapUpgrade
!define MUI_CUSTOMFUNCTION_UNGUIINIT un.OapGuiInit
!macro OAP_UNINSTALL_GUIINIT
  Function un.OapGuiInit
    Push $0
    Push $1
    Push $R8
    Push $R9
    StrCpy $OapUpgrade 0
    StrCpy $R9 "$INSTDIR"
    StrCpy $R8 "$R9" "" -1
    ${If} $R8 == "\"
      StrCpy $R9 "$R9" -1
    ${EndIf}
    ${If} $UpdateMode = 1
      StrCpy $OapUpgrade 1
    ${ElseIf} "$EXEDIR" == "$R9"
      System::Call 'kernel32::GetCurrentProcessId() i .r0'
      nsExec::ExecToStack `powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\uninstall-context.ps1" -UninstallerPid $0 -Version "${VERSION}"`
      Pop $0 ; exit code
      Pop $1 ; "remove" or "upgrade", then a line break
      StrCpy $1 "$1" 6
      ${If} $1 != "remove"
        StrCpy $OapUpgrade 1
      ${EndIf}
    ${EndIf}
    ${If} $OapUpgrade = 1
      StrCpy $PassiveMode 1
    ${EndIf}
    Pop $R9
    Pop $R8
    Pop $1
    Pop $0
  FunctionEnd
!macroend

!macro NSIS_HOOK_POSTINSTALL
  nsExec::Exec 'netsh advfirewall firewall delete rule name="${OAP_FW_SENDER_RULE}"'
  Pop $0
  nsExec::Exec 'netsh advfirewall firewall add rule name="${OAP_FW_SENDER_RULE}" dir=in action=allow program="$INSTDIR\engine\bin\open-airplay-sender.exe" enable=yes profile=any'
  Pop $0
  DetailPrint "Firewall rule for the mirror sender: netsh exit code $0"
  ${If} ${FileExists} "$INSTDIR\engine\virtual-display\x64\MttVDD.inf"
    StrCpy $3 ""
    IfSilent 0 +2
      StrCpy $3 "-SilentInstall"
    nsExec::ExecToStack `"$SYSDIR\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\install-virtual-display.ps1" -PackageDirectory "$INSTDIR\engine\virtual-display" $3`
    Pop $0
    Pop $1
    DetailPrint "Virtual display driver: $1"
    FileOpen $2 "$INSTDIR\virtual-display-install.log" w
    FileWrite $2 "$1$\r$\n"
    FileClose $2
    ${If} $0 == 0
      nsExec::ExecToStack /TIMEOUT=20000 '"$INSTDIR\deskcast.exe" --park-virtual-display'
      Pop $0
      Pop $1
      DetailPrint "Disconnecting the idle virtual display (exit $0): $1"
      FileOpen $2 "$INSTDIR\virtual-display-install.log" a
      FileSeek $2 0 END
      FileWrite $2 "Disconnecting the idle virtual display (exit $0): $1$\r$\n"
      FileClose $2
      ${If} $0 != 0
        MessageBox MB_ICONEXCLAMATION|MB_OK "Windows left the virtual display connected. Display Cast will retry when it starts. See virtual-display-install.log in the installation folder for details." /SD IDOK
      ${EndIf}
    ${ElseIf} $0 == 3010
      SetRebootFlag true
      SetErrorLevel 3010
    ${ElseIf} $0 != 0
      SetErrorLevel 1
      MessageBox MB_ICONEXCLAMATION|MB_OK "Display Cast installed, but Windows could not install its virtual display driver. Open the installer details for the error.$\r$\n$1" /SD IDOK
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; Stop this install's app and sidecars so their files can be removed.
  nsExec::Exec `powershell -NoProfile -NonInteractive -Command "Get-Process deskcast,DeskCast.Panel,open-airplay-sender,ffmpeg,oap-sender -ErrorAction SilentlyContinue | Where-Object { $$_.Path -like '$INSTDIR\*' } | Stop-Process -Force"`
  Pop $0
  Delete "$INSTDIR\virtual-display-install.log"
  ${If} $UpdateMode <> 1
  ${AndIf} $OapUpgrade <> 1
    nsExec::Exec 'schtasks /Delete /TN "Display Cast Virtual Display" /F'
    Pop $0
  ${EndIf}
  nsExec::Exec 'netsh advfirewall firewall delete rule name="${OAP_FW_SENDER_RULE}"'
  Pop $0
  ; The uninstaller's "Also delete my settings and saved pairings" box (Tauri's delete-app-data box, worded in
  ; English.nsh) is unticked by default, and a silent uninstall never ticks it. Ticked, Tauri removes the
  ; config and local data folders (settings, pairing keys, logs) after this hook; here, while the bundled
  ; script is still installed, the saved pairings in Credential Manager go too: cast devices
  ; (deskcast-cast:) and the mirror sender's TVs (deskcast:). Never on an update.
  ${If} $OapUpgrade = 1
    StrCpy $DeleteAppDataCheckboxState 0 ; Tauri's folder removal checks it after this hook
  ${EndIf}
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    ; This runs as the account the uninstaller runs as. If that isn't the account signed in (a standard
    ; user's uninstall approved by an administrator), the script names the account it cleaned and says
    ; the signed-in user's data stayed. Tauri also removes the legacy folders for this account.
    nsExec::ExecToStack `powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\forget-credentials.ps1" -AppId "deskcast" ${OAP_CREDENTIAL_PREFIXES}`
    Pop $0 ; 0 all done; 1 some entries left; 2 another (or an unidentified) account's data may remain; 3 both (other: PowerShell failed)
    Pop $1 ; what it did and what is left, in words (counts only, never the entries)
    DetailPrint "Credential Manager: $1"
    ${If} $0 <> 0
      DetailPrint "Not all saved settings and pairings were removed (exit code $0)."
      MessageBox MB_ICONEXCLAMATION|MB_OK "The uninstall finished, but not everything was removed.$\r$\n$\r$\n$1" /SD IDOK
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    SetShellVarContext current
    RMDir /r "$APPDATA\deskcast"
    RMDir /r "$LOCALAPPDATA\deskcast"
  ${EndIf}
!macroend
