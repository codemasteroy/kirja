; Tauri registers associated files with the app icon; use our document icons instead.
; Each class name is `fileAssociations[i].name` in tauri.conf.json. Tauri removes the
; whole class on uninstall, so no uninstall hook is needed.
!macro NSIS_HOOK_POSTINSTALL
  WriteRegStr SHCTX "Software\Classes\Kirja-kirjanpito\DefaultIcon" "" "$\"$INSTDIR\document.ico$\",0"
  WriteRegStr SHCTX "Software\Classes\Kirja-kuittipaketti\DefaultIcon" "" "$\"$INSTDIR\kuitti.ico$\",0"
  !insertmacro UPDATEFILEASSOC
!macroend
