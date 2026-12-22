; Installer hooks: the service is registered by knit-spool-service.exe itself, elevated, because
; the installer is per-machine. Upgrades stop it first so its files can be replaced.

!macro NSIS_HOOK_PREINSTALL
  ; Installing over an existing copy: stop the service, then clear the bundled Java runtime and
  ; spool release so files from the previous build can't linger beside the new ones. Settings and
  ; messages live in ProgramData and are untouched.
  ${If} ${FileExists} "$INSTDIR\knit-spool-service.exe"
    nsExec::ExecToLog '"$INSTDIR\knit-spool-service.exe" stop'
    RMDir /r "$INSTDIR\runtime"
    RMDir /r "$INSTDIR\spool"
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTINSTALL
  DetailPrint "Setting up the Knit Spool service..."
  nsExec::ExecToLog '"$INSTDIR\knit-spool-service.exe" install'
  Pop $0
  ${If} $0 != "0"
  ${AndIf} $PassiveMode <> 1
    MessageBox MB_ICONEXCLAMATION|MB_OK "The Knit Spool service could not be set up (code $0). Reinstall, or check C:\ProgramData\KnitSpool\logs."
  ${EndIf}
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; During an update the installer runs the old uninstaller; keep the service registered then.
  ${If} $UpdateMode <> 1
    ; Take the public address down first, while the settings that say which one is ours exist.
    nsExec::ExecToLog '"$INSTDIR\knit-spool-service.exe" unpublish'
    Pop $0
    ${If} $0 != "0"
      MessageBox MB_ICONEXCLAMATION|MB_OK "Knit Spool couldn't turn off its public address in Tailscale. After uninstalling, run $\"tailscale serve status$\" in a terminal and turn off any entry you don't recognise." /SD IDOK
    ${EndIf}
    nsExec::ExecToLog '"$INSTDIR\knit-spool-service.exe" uninstall'
  ${Else}
    nsExec::ExecToLog '"$INSTDIR\knit-spool-service.exe" stop'
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; "Delete the application data" also removes the service's settings, access key and stored
  ; messages, so a new install starts from the beginning. The uninstaller itself has just removed
  ; the app's own folders and its start-at-sign-in entry; this finishes what it leaves behind.
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run" "${PRODUCTNAME}"
    ; Files can stay in use for a moment after the spool and the window close, so try for a while.
    StrCpy $0 0
    ${Do}
      RMDir /r "$COMMONPROGRAMDATA\KnitSpool"
      RMDir /r "$APPDATA\${BUNDLEID}"
      RMDir /r "$LOCALAPPDATA\${BUNDLEID}"
      ${IfNot} ${FileExists} "$COMMONPROGRAMDATA\KnitSpool\*.*"
      ${AndIfNot} ${FileExists} "$APPDATA\${BUNDLEID}\*.*"
      ${AndIfNot} ${FileExists} "$LOCALAPPDATA\${BUNDLEID}\*.*"
        ${Break}
      ${EndIf}
      IntOp $0 $0 + 1
      Sleep 500
    ${LoopUntil} $0 >= 20
    ${If} ${FileExists} "$COMMONPROGRAMDATA\KnitSpool\*.*"
      MessageBox MB_ICONEXCLAMATION|MB_OK "Some of Knit Spool's data couldn't be deleted. Restart the PC, then delete this folder:$\n$\n$COMMONPROGRAMDATA\KnitSpool" /SD IDOK
    ${EndIf}
  ${EndIf}
!macroend
