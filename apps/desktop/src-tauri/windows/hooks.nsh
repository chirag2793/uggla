; Extra steps for the Uggla installer (Tauri NSIS hooks).

; Tauri's own "Delete the application data" box on the uninstall page removes folders named
; after the app identifier. Uggla keeps its data (database, bots, chats, settings) in
; %LOCALAPPDATA%\Uggla, so the same box has to remove that folder too. It stays off unless the
; person ticks it (or passes /DELETEAPPDATA), and it is never touched during an update.
!macro NSIS_HOOK_POSTUNINSTALL
  ${If} $DeleteAppDataCheckboxState = 1
  ${AndIf} $UpdateMode <> 1
    SetShellVarContext current
    RmDir /r "$LOCALAPPDATA\Uggla"
  ${EndIf}
!macroend
