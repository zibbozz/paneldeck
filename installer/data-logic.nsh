; Logik der Datensuche und Übernahme (#472): Suche, Übernahme (kopieren). Ohne Seiten, ohne Sections – darum auch im
; Mini-Installer von tools/installer-logic-test.ps1 nutzbar. Eingebunden von data-finder.nsh; braucht LogicLib.nsh,
; FileFunc.nsh, TextFunc.nsh, ${StrStr} (StrFunc), aus backup-data.nsh BACKUP_ROOT, $PdTakeSrc, PD_HAS_DATA und
; PdDataBusy, und die LangStrings STR_TakeFail, STR_TakeBusy, STR_TakeRestored, STR_TakeLeftover, STR_TakeRollback,
; STR_TakeKept. Beschreibung der Suche und Übernahme: siehe data-finder.nsh.

!define PD_MAX_FINDS 4

Var PdFindIni
Var PdFindCount
Var PdTarget
Var PdTargetData

; Ordner $R0 mit Paneldeck-Daten? → $R1 = "1" oder "".
Function PdHasData
  !insertmacro PD_HAS_DATA "$R0" $R1
FunctionEnd

; $R0 bis zum ersten Zeichen $R1 teilen: $R2 = Teil davor (ganz, wenn es fehlt), $R3 = Rest danach. Benutzt $8, $9.
Function PdUpTo
  StrCpy $9 0
  StrCpy $R2 $R0
  StrCpy $R3 ""
  ${Do}
    StrCpy $8 $R0 1 $9
    ${If} $8 == ""
      ${Break}
    ${EndIf}
    ${If} $8 == $R1
      StrCpy $R2 $R0 $9
      IntOp $9 $9 + 1
      StrCpy $R3 $R0 "" $9
      ${Break}
    ${EndIf}
    IntOp $9 $9 + 1
  ${Loop}
FunctionEnd

; Größe in KB ($R0) als Text ($R1). Benutzt $8, $9.
Function PdFmtKB
  ${If} $R0 >= 1024
    IntOp $8 $R0 / 1024
    IntOp $9 $R0 % 1024
    IntOp $9 $9 * 10
    IntOp $9 $9 / 1024
    StrCpy $R1 "$8.$9 MB"
  ${Else}
    StrCpy $R1 "$R0 KB"
  ${EndIf}
FunctionEnd

; Neuere Dateizeit? Vergleicht ${F} mit $2/$3 (hoch/tief) und merkt sich die neueste in $2/$3/$4.
!macro PD_NEWER F
  ClearErrors
  GetFileTime "${F}" $0 $1
  ${IfNot} ${Errors}
    ${If} $0 U> $2
    ${OrIf} $0 == $2
    ${AndIf} $1 U> $3
      StrCpy $2 $0
      StrCpy $3 $1
      StrCpy $4 "${F}"
    ${EndIf}
  ${EndIf}
!macroend

; Fund $5 (Pfad) mit Versionshinweis $6 aufnehmen, wenn er zählt (siehe oben). Benutzt $0-$4, $7-$9, $R0-$R3.
Function PdAddFind
  ${DoWhile} $5 != ""
    StrCpy $0 $5 1 -1
    ${If} $0 != "\"
      ${Break}
    ${EndIf}
    StrCpy $5 $5 -1
  ${Loop}
  ${If} $5 == ""
  ${OrIf} $PdFindCount >= ${PD_MAX_FINDS}
    Return
  ${EndIf}
  ; Nur volle Pfade (X:\… oder \\server\freigabe\…), keine Laufwerks- oder Freigabe-Wurzel, kein „/“, „..“ oder „?“
  ; (\\?\…): sonst wären Vergleiche unten unsicher, und die Größe würde über ein ganzes Laufwerk gezählt.
  ${StrStr} $0 $5 "/"
  ${If} $0 != ""
    Return
  ${EndIf}
  ${StrStr} $0 $5 "?"
  ${If} $0 != ""
    Return
  ${EndIf}
  ${StrStr} $0 "$5\" "\..\"
  ${If} $0 != ""
    Return
  ${EndIf}
  ${StrStr} $0 "$5\" "\.\"
  ${If} $0 != ""
    Return
  ${EndIf}
  StrCpy $0 $5 2
  ${If} $0 == "\\"
    ; \\server\freigabe\ordner: nach „\\“ mindestens drei Teile
    StrCpy $R0 $5 "" 2
    StrCpy $R1 "\"
    Call PdUpTo
    StrCpy $R0 $R3
    Call PdUpTo
    ${If} $R3 == ""
      Return
    ${EndIf}
  ${Else}
    StrCpy $0 $5 2 1
    StrLen $1 $5
    ${If} $0 != ":\"
    ${OrIf} $1 < 4
      Return
    ${EndIf}
  ${EndIf}
  ; nie das Ziel, nichts darin, nichts darüber, keine Geschwister wie paneldeck-data.takeover/.replaced
  ${If} $5 == $PdTarget
    Return
  ${EndIf}
  StrLen $1 "$PdTarget\"
  StrCpy $0 "$5" $1
  ${If} $0 == "$PdTarget\"
    Return
  ${EndIf}
  StrLen $1 "$PdTarget."
  StrCpy $0 "$5" $1
  ${If} $0 == "$PdTarget."
    Return
  ${EndIf}
  StrLen $1 "$5\"
  StrCpy $0 "$PdTarget" $1
  ${If} $0 == "$5\"
    Return
  ${EndIf}
  ${StrStr} $0 "$5\" "\profiles\"
  ${If} $0 != ""
    Return
  ${EndIf}
  StrCpy $R0 $5
  Call PdHasData
  ${If} $R1 != "1"
    Return
  ${EndIf}
  StrCpy $0 0
  ${DoWhile} $0 < $PdFindCount
    ReadINIStr $1 $PdFindIni "f$0" "path"
    ${If} $1 == $5
      Return
    ${EndIf}
    IntOp $0 $0 + 1
  ${Loop}
  ; Version der paneldeck.exe daneben (…\paneldeck-data → …\paneldeck.exe), sonst der Hinweis
  StrCpy $7 $6
  ${GetFileName} "$5" $0
  ${If} $0 == "paneldeck-data"
    ${GetParent} "$5" $1
    ClearErrors
    GetDLLVersion "$1\paneldeck.exe" $2 $3
    ${IfNot} ${Errors}
      IntOp $0 $2 >> 16
      IntOp $0 $0 & 0xFFFF
      IntOp $1 $2 & 0xFFFF
      IntOp $4 $3 >> 16
      IntOp $4 $4 & 0xFFFF
      StrCpy $7 "$0.$1.$4"
    ${EndIf}
  ${EndIf}
  ${If} $7 == ""
    StrCpy $7 "–"
  ${EndIf}
  ; letzte Änderung: neueste der Erkennungsdateien
  StrCpy $2 0
  StrCpy $3 0
  StrCpy $4 ""
  !insertmacro PD_NEWER "$5\settings.json"
  !insertmacro PD_NEWER "$5\state.json"
  !insertmacro PD_NEWER "$5\paneldeck.db"
  !insertmacro PD_NEWER "$5\paneldeck.db-wal"
  WriteINIStr $PdFindIni "f$PdFindCount" "hi" $2
  WriteINIStr $PdFindIni "f$PdFindCount" "lo" $3
  StrCpy $8 "–"
  ${If} $4 != ""
    ${GetTime} "$4" "M" $0 $1 $2 $3 $R0 $R1 $9
    StrCpy $8 "$2-$1-$0 $R0:$R1"
  ${EndIf}
  WriteINIStr $PdFindIni "f$PdFindCount" "path" $5
  WriteINIStr $PdFindIni "f$PdFindCount" "ver" $7
  WriteINIStr $PdFindIni "f$PdFindCount" "time" $8
  ${GetSize} "$5" "/S=0K" $0 $1 $2
  StrCpy $R0 $0
  Call PdFmtKB
  WriteINIStr $PdFindIni "f$PdFindCount" "size" $R1
  IntOp $PdFindCount $PdFindCount + 1
FunctionEnd

; Datenordner aus einer Befehlszeile $R5 (Autostart, Kontextmenü): „paneldeck-data“ neben dem Programm und --data-dir.
; Benutzt $R0-$R3, $R6 und alles von PdAddFind.
Function PdAddFromCommand
  ${If} $R5 == ""
    Return
  ${EndIf}
  StrCpy $R6 $R5 1
  ${If} $R6 == '"'
    StrCpy $R0 $R5 "" 1
    StrCpy $R1 '"'
  ${Else}
    StrCpy $R0 $R5
    StrCpy $R1 " "
  ${EndIf}
  Call PdUpTo
  ${GetParent} "$R2" $R6
  ${If} $R6 != ""
    StrCpy $5 "$R6\paneldeck-data"
    StrCpy $6 ""
    Call PdAddFind
  ${EndIf}
  ${StrStr} $R6 $R5 "--data-dir "
  ${If} $R6 != ""
    StrCpy $R6 $R6 "" 11
    StrCpy $R0 $R6 1
    ${If} $R0 == '"'
      StrCpy $R0 $R6 "" 1
      StrCpy $R1 '"'
    ${Else}
      StrCpy $R0 $R6
      StrCpy $R1 " "
    ${EndIf}
    Call PdUpTo
    StrCpy $5 $R2
    StrCpy $6 ""
    Call PdAddFind
  ${EndIf}
FunctionEnd

; Ziel-Datenordner bestimmen und prüfen ($PdTarget, $PdTargetData).
Function PdTargetState
  Push $R0
  Push $R1
  StrCpy $PdTarget "$INSTDIR\paneldeck-data"
  StrCpy $R0 $PdTarget
  Call PdHasData
  StrCpy $PdTargetData $R1
  Pop $R1
  Pop $R0
FunctionEnd

; Alle Orte durchsuchen → $PdFindIni ([f0] … mit path, ver, time, size, hi, lo), $PdFindCount.
Function PdSearch
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $5
  Push $6
  Push $7
  Push $8
  Push $9
  Push $R0
  Push $R1
  Push $R2
  Push $R3
  Push $R4
  Push $R5
  Push $R6
  Push $R7
  Push $R8
  Push $R9
  InitPluginsDir
  StrCpy $PdFindIni "$PLUGINSDIR\pd-finds.ini"
  Delete $PdFindIni
  StrCpy $PdFindCount 0
  Call PdTargetState
  ; 1. Brotkrume
  ClearErrors
  FileOpen $R7 "${BACKUP_ROOT}\data-folders.txt" r
  ${IfNot} ${Errors}
    ${Do}
      ClearErrors
      FileReadUTF16LE $R7 $R8
      ${If} ${Errors}
        ${Break}
      ${EndIf}
      ${TrimNewLines} "$R8" $R8
      StrCpy $R0 $R8 1
      ${If} $R0 == "${U+FEFF}"
        StrCpy $R8 $R8 "" 1
        StrCpy $R0 $R8 1
      ${EndIf}
      ${If} $R8 == ""
      ${OrIf} $R0 == "#"
        ${Continue}
      ${EndIf}
      StrCpy $R0 $R8
      StrCpy $R1 "$\t"
      Call PdUpTo
      StrCpy $5 $R2
      StrCpy $R0 $R3
      Call PdUpTo
      StrCpy $6 $R2
      Call PdAddFind
    ${Loop}
    FileClose $R7
  ${EndIf}
  ; 2. Umgebung des Prozesses
  ReadEnvStr $5 PANELDECK_DATA
  StrCpy $6 ""
  Call PdAddFind
!ifndef PD_TEST_NO_SYSTEM
  ; 3. Registry
  ReadRegStr $R5 HKCU "Software\Paneldeck" "InstallDir"
  ${If} $R5 != ""
    StrCpy $5 "$R5\paneldeck-data"
    StrCpy $6 ""
    Call PdAddFind
  ${EndIf}
  ReadRegStr $R5 HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Paneldeck" "InstallLocation"
  ${If} $R5 != ""
    StrCpy $5 "$R5\paneldeck-data"
    StrCpy $6 ""
    Call PdAddFind
  ${EndIf}
  StrCpy $R9 0
  ${Do}
    ClearErrors
    EnumRegValue $R8 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" $R9
    ${If} ${Errors}
    ${OrIf} $R8 == ""
      ${Break}
    ${EndIf}
    IntOp $R9 $R9 + 1
    StrCpy $R6 $R8 9
    ${If} $R6 == "Paneldeck"
      ReadRegStr $R5 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" $R8
      Call PdAddFromCommand
    ${EndIf}
  ${Loop}
  ReadRegStr $R5 HKCU "Software\Classes\Directory\shell\Paneldeck\command" ""
  Call PdAddFromCommand
  ReadRegStr $R5 HKCU "Software\Classes\Directory\Background\shell\Paneldeck\command" ""
  Call PdAddFromCommand
  ReadRegStr $R5 HKCU "Environment" "PANELDECK_DATA"
  ${If} $R5 != ""
    ExpandEnvStrings $5 $R5
    StrCpy $6 ""
    Call PdAddFind
  ${EndIf}
  ; 4. Standardorte
  StrCpy $5 "$APPDATA\Paneldeck"
  StrCpy $6 ""
  Call PdAddFind
  StrCpy $5 "$LOCALAPPDATA\Programs\Paneldeck\paneldeck-data"
  StrCpy $6 ""
  Call PdAddFind
!endif
  ClearErrors
  Pop $R9
  Pop $R8
  Pop $R7
  Pop $R6
  Pop $R5
  Pop $R4
  Pop $R3
  Pop $R2
  Pop $R1
  Pop $R0
  Pop $9
  Pop $8
  Pop $7
  Pop $6
  Pop $5
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd

; Index des neuesten Funds → $0 (benutzt $1-$4).
Function PdNewest
  StrCpy $0 0
  StrCpy $1 0
  ReadINIStr $2 $PdFindIni "f0" "hi"
  ReadINIStr $3 $PdFindIni "f0" "lo"
  ${DoWhile} $1 < $PdFindCount
    ReadINIStr $4 $PdFindIni "f$1" "hi"
    ${If} $4 U> $2
      StrCpy $0 $1
      StrCpy $2 $4
      ReadINIStr $3 $PdFindIni "f$1" "lo"
    ${ElseIf} $4 == $2
      ReadINIStr $4 $PdFindIni "f$1" "lo"
      ${If} $4 U> $3
        StrCpy $0 $1
        StrCpy $3 $4
      ${EndIf}
    ${EndIf}
    IntOp $1 $1 + 1
  ${Loop}
FunctionEnd

; Eintrag $1 oben im Datenordner nie übernehmen (wie full_backup::EXCLUDED; die Datenbank samt -wal wird kopiert, -shm
; nicht)? → $0 = "1".
Function PdSkipName
  StrCpy $0 ""
  ${If} $1 == "."
  ${OrIf} $1 == ".."
  ${OrIf} $1 == "instance.lock"
  ${OrIf} $1 == "ipc.json"
  ${OrIf} $1 == "clipboard"
  ${OrIf} $1 == "backups"
  ${OrIf} $1 == "llamacpp-work"
  ${OrIf} $1 == "profiles"
  ${OrIf} $1 == "restore.pending"
  ${OrIf} $1 == "full-restore.pending"
  ${OrIf} $1 == "cleanup-pending.json"
  ${OrIf} $1 == ".restore-staging"
  ${OrIf} $1 == ".restore-old"
  ${OrIf} $1 == ".takeover-source"
  ${OrIf} $1 == ".probe"
  ${OrIf} $1 == "paneldeck.db-shm"
    StrCpy $0 "1"
  ${EndIf}
  StrCpy $2 $1 "" -4
  ${If} $2 == ".tmp"
    StrCpy $0 "1"
  ${EndIf}
  StrCpy $2 $1 "" -8
  ${If} $2 == ".partial"
    StrCpy $0 "1"
  ${EndIf}
FunctionEnd

; Testhaken (nur tools/installer-logic-test.ps1, -DPD_TEST_HOOKS): Umgebungsvariable PD_TEST_FAIL = Liste wie
; ",swap,rollback," lässt die genannten Umbenennungen scheitern.
!ifdef PD_TEST_HOOKS
Var PdTestFail
!endif
; FROM → TO umbenennen; danach Fehlerflag wie bei Rename. Benutzt $R1 (nur mit Testhaken).
!macro PD_TAKE_RENAME FROM TO POINT
!ifdef PD_TEST_HOOKS
  ${StrStr} $R1 "$PdTestFail" ",${POINT},"
  ClearErrors
  ${If} $R1 != ""
    SetErrors
  ${Else}
    Rename "${FROM}" "${TO}"
  ${EndIf}
!else
  ClearErrors
  Rename "${FROM}" "${TO}"
!endif
!macroend

; Ordner NAME (profiles, backups) des bisherigen Datenordners in den neuen übernehmen (die Übernahme bringt ihn nie mit,
; PdSkipName). Hat der neue ihn schon oder scheitert das Verschieben: $3 = Pfad von .replaced (bleibt dann liegen).
!macro PD_TAKE_CARRY NAME
  ${If} $3 == ""
  ${AndIf} ${FileExists} "$INSTDIR\paneldeck-data.replaced\${NAME}"
    ${If} ${FileExists} "$INSTDIR\paneldeck-data\${NAME}"
      StrCpy $3 "$INSTDIR\paneldeck-data.replaced"
    ${Else}
      !insertmacro PD_TAKE_RENAME "$INSTDIR\paneldeck-data.replaced\${NAME}" "$INSTDIR\paneldeck-data\${NAME}" "carry"
      ${If} ${Errors}
        StrCpy $3 "$INSTDIR\paneldeck-data.replaced"
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

; Gewählten Fund in den Ziel-Datenordner KOPIEREN (nach BackupDataDir). Ablauf: Kopie nach paneldeck-data.takeover (muss
; settings.json, state.json oder paneldeck.db enthalten), bisherigen Datenordner nach paneldeck-data.replaced, Kopie an
; seinen Platz, profiles\ und backups\ aus .replaced in den neuen Ordner verschieben, erst dann .replaced löschen.
; Scheitert etwas vor dem Tausch, bleibt der bisherige Datenordner unverändert; scheitert das Zurückholen oder das
; Verschieben, bleibt .replaced liegen und die Meldung nennt den Pfad. Nie wird ein vorhandenes .replaced gelöscht: fehlt
; paneldeck-data, kommt es zurück (Rest eines abgebrochenen Tauschs), sonst wird nichts übernommen. Läuft Paneldeck auf dem
; Ziel (instance.lock gesperrt, auch in profiles\…), wird nichts übernommen. Das Setup läuft in jedem Fall weiter.
Function PdApplyTakeover
  ${If} $PdTakeSrc == ""
    Return
  ${EndIf}
!ifndef PD_TEST_SILENT_TAKEOVER
  ; nur tools/installer-logic-test.ps1 übernimmt still (sein Mini-Installer läuft mit /S)
  ${If} ${Silent}
    Return
  ${EndIf}
!endif
  Push $0
  Push $1
  Push $2
  Push $3
  Push $4
  Push $R0
  Push $R1
!ifdef PD_TEST_HOOKS
  ReadEnvStr $PdTestFail PD_TEST_FAIL
!endif
  ; paneldeck-data.takeover ist nur ein Arbeitsordner des Setups (Kopie der Quelle, die bleibt)
  StrCpy $4 "$INSTDIR\paneldeck-data.takeover"
  RMDir /r "$4"
  ; Rest eines abgebrochenen Tauschs: paneldeck-data fehlt, .replaced ist da → zurückholen, nichts übernehmen (dieser
  ; Stand ist in diesem Lauf nicht gesichert worden). Ist .replaced neben paneldeck-data da → nichts anfassen.
  ${If} ${FileExists} "$INSTDIR\paneldeck-data.replaced"
    ${IfNot} ${FileExists} "$INSTDIR\paneldeck-data"
      !insertmacro PD_TAKE_RENAME "$INSTDIR\paneldeck-data.replaced" "$INSTDIR\paneldeck-data" "recover"
      ${IfNot} ${Errors}
        DetailPrint "paneldeck-data: restored from paneldeck-data.replaced"
        MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_TakeRestored)" /SD IDOK
        Goto pd_take_done
      ${EndIf}
    ${EndIf}
    DetailPrint "paneldeck-data: leftover $INSTDIR\paneldeck-data.replaced"
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_TakeLeftover)$\n$\n$INSTDIR\paneldeck-data.replaced" /SD IDOK
    Goto pd_take_done
  ${EndIf}
  Call PdDataBusy
  ${If} $PdBusy != ""
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_TakeBusy)" /SD IDOK
    Goto pd_take_done
  ${EndIf}
  StrCpy $3 ""
  ClearErrors
  CreateDirectory "$4"
  ${If} ${Errors}
    StrCpy $3 "$4"
  ${Else}
    DetailPrint "paneldeck-data <- $PdTakeSrc"
    ClearErrors
    FindFirst $R0 $1 "$PdTakeSrc\*.*"
    ${If} ${Errors}
      ; Quelle weg oder nicht lesbar: nie eine leere Kopie einsetzen
      StrCpy $3 "$PdTakeSrc"
    ${Else}
      ${DoWhile} $1 != ""
        Call PdSkipName
        ${If} $0 != "1"
          ClearErrors
          CopyFiles /SILENT "$PdTakeSrc\$1" "$4"
          ${If} ${Errors}
          ${OrIfNot} ${FileExists} "$4\$1"
            StrCpy $3 "$PdTakeSrc\$1"
            ${Break}
          ${EndIf}
        ${EndIf}
        ClearErrors
        FindNext $R0 $1
      ${Loop}
      FindClose $R0
    ${EndIf}
  ${EndIf}
  ; Die Kopie muss Paneldeck-Daten enthalten
  ${If} $3 == ""
    !insertmacro PD_HAS_DATA "$4" $0
    ${If} $0 != "1"
      StrCpy $3 "$PdTakeSrc"
    ${EndIf}
  ${EndIf}
  ${If} $3 != ""
    RMDir /r "$4"
    DetailPrint "paneldeck-data: takeover failed ($3)"
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_TakeFail)$\n$\n$3" /SD IDOK
    Goto pd_take_done
  ${EndIf}
  ; Tauschen; $2 = "1", wenn der bisherige Datenordner nach .replaced ging
  StrCpy $2 ""
  ${If} ${FileExists} "$INSTDIR\paneldeck-data"
    !insertmacro PD_TAKE_RENAME "$INSTDIR\paneldeck-data" "$INSTDIR\paneldeck-data.replaced" "replace"
    ${If} ${Errors}
      RMDir /r "$4"
      MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_TakeBusy)" /SD IDOK
      Goto pd_take_done
    ${EndIf}
    StrCpy $2 "1"
  ${EndIf}
  !insertmacro PD_TAKE_RENAME "$4" "$INSTDIR\paneldeck-data" "swap"
  ${If} ${Errors}
    ${If} $2 == "1"
      !insertmacro PD_TAKE_RENAME "$INSTDIR\paneldeck-data.replaced" "$INSTDIR\paneldeck-data" "rollback"
      ${If} ${Errors}
        ; Kopie bleibt in .takeover, der bisherige Stand in .replaced – beide nennen, nichts löschen
        DetailPrint "paneldeck-data: rollback failed ($INSTDIR\paneldeck-data.replaced)"
        MessageBox MB_OK|MB_ICONSTOP "$(STR_TakeRollback)$\n$\n$INSTDIR\paneldeck-data.replaced" /SD IDOK
        Goto pd_take_done
      ${EndIf}
    ${EndIf}
    RMDir /r "$4"
    DetailPrint "paneldeck-data: takeover failed (rename)"
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_TakeFail)" /SD IDOK
    Goto pd_take_done
  ${EndIf}
  ${If} $2 == "1"
    ; profiles\ und backups\ des bisherigen Datenordners mitnehmen; erst dann .replaced löschen (sein Inhalt liegt
    ; zusätzlich in der Sicherung vor dem Update, BackupDataDir)
    !insertmacro PD_TAKE_CARRY "profiles"
    !insertmacro PD_TAKE_CARRY "backups"
    ${If} $3 == ""
      RMDir /r "$INSTDIR\paneldeck-data.replaced"
    ${Else}
      DetailPrint "paneldeck-data: kept $3"
      MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_TakeKept)$\n$\n$3" /SD IDOK
    ${EndIf}
  ${EndIf}
  pd_take_done:
  ClearErrors
  Pop $R1
  Pop $R0
  Pop $4
  Pop $3
  Pop $2
  Pop $1
  Pop $0
FunctionEnd
