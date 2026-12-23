; Installer hooks: the service is registered by knit-spool-service.exe itself, elevated, because
; the installer is per-machine. Upgrades stop it first so its files can be replaced.

; Running a newer installer by hand over an older copy updates it straight away, the same way the
; in-app update does. Tauri's own page for this recommends uninstalling first, which turns off the
; public address and offers to delete the access key that phones connect with.
; This runs once the window exists and before its first page, so never for a silent install.
!define MUI_CUSTOMFUNCTION_GUIINIT UpdateOlderVersion
Var UpdatingByHand

; Tauri inserts this among the installer's pages, after everything the function needs is defined.
!macro NSIS_HOOK_PREFINISHPAGE
  Function UpdateOlderVersion
    ; The in-app update asks for all this itself.
    ${If} $PassiveMode = 1
    ${OrIf} $UpdateMode = 1
      Return
    ${EndIf}
    ReadRegStr $ExistingVersion SHCTX "${UNINSTKEY}" "DisplayVersion"
    ${If} $ExistingVersion == ""
      Return
    ${EndIf}
    nsis_tauri_utils::SemverCompare "${VERSION}" $ExistingVersion
    Pop $VersionCompareResult
    ${If} $VersionCompareResult = 1
      StrCpy $PassiveMode 1
      StrCpy $UpdateMode 1
      StrCpy $UpdatingByHand 1
    ${EndIf}
  FunctionEnd
!macroend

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
    ${If} $PassiveMode <> 1
    ${OrIf} $UpdatingByHand = 1
      MessageBox MB_ICONEXCLAMATION|MB_OK "The Knit Spool service could not be set up (code $0). Reinstall, or check C:\ProgramData\KnitSpool\logs."
    ${EndIf}
  ${EndIf}
  ; There's no last page offering to open the app, so open it to show that the update is done.
  ${If} $UpdatingByHand = 1
    Call RunMainBinary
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
