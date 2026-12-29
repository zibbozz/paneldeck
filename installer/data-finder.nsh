; Daten an anderen Orten finden, Übersichtsseite und Übernahme (#472). Eingebunden von paneldeck.nsi HINTER den Sections
; (braucht ${SecMain} usw.); braucht LogicLib.nsh, FileFunc.nsh, TextFunc.nsh, WordFunc.nsh, nsDialogs.nsh, Sections.nsh,
; ${StrStr} (StrFunc), BACKUP_ROOT (backup-data.nsh) und die LangStrings STR_Find*/STR_Ov*/STR_St*/STR_Take*.
;
; Suche (PdSearch, nur Lesen, keine Laufwerkssuche): Brotkrume ${BACKUP_ROOT}\data-folders.txt (schreibt Paneldeck bei
; jedem Start, UTF-16LE, je Zeile <pfad><TAB><version><TAB><zeit>), Registry (HKCU Software\Paneldeck InstallDir,
; Uninstall\Paneldeck InstallLocation, Run-Werte „Paneldeck…“, Kontextmenü-Befehle, PANELDECK_DATA in HKCU\Environment)
; samt Prozess-Umgebung PANELDECK_DATA, Standardorte %APPDATA%\Paneldeck und %LOCALAPPDATA%\Programs\Paneldeck\paneldeck-data.
; Ein Fund zählt nur, wenn darin settings.json, state.json oder paneldeck.db liegt; nie der Ziel-Datenordner selbst, keiner
; darin oder darüber, keine Geschwister wie paneldeck-data.replaced, keine Profile (…\profiles\…), nur volle Pfade (X:\…
; oder \\server\freigabe\…; keine Laufwerks-/Freigabe-Wurzel, kein „/“, „..“, „?“), höchstens PD_MAX_FINDS. Mit
; -DPD_TEST_NO_SYSTEM (nur Tests,
; tools/installer-logic-test.ps1) nur die Brotkrume und PANELDECK_DATA der Prozess-Umgebung – keine Registry, keine echten
; Standardorte.
;
; Seite „Daten gefunden“: je Fund Pfad, Version der paneldeck.exe daneben (sonst aus der Brotkrume), letzte Änderung, Größe;
; *Nicht übernehmen* immer wählbar. Ist der Ziel-Datenordner leer/frisch, ist der neueste Fund vorausgewählt; sonst *Nicht
; übernehmen*, und ein Fund lässt sich nur mit dem Häkchen *Ziel ersetzen (wird vorher gesichert)* übernehmen. Im stillen
; Modus erscheint keine Seite und es wird nie übernommen.
;
; Übernahme (PdApplyTakeover, in SecMain nach BackupDataDir): immer KOPIEREN (das Original bleibt), erst nach
; paneldeck-data.takeover, dann tauschen; profiles\ und backups\ des bisherigen Datenordners wandern in den neuen, der
; ganze bisherige Inhalt liegt außerdem in der Sicherung vor dem Update. Läuft Paneldeck auf dem Ziel, wird nichts
; übernommen. Einzelheiten: data-logic.nsh.


!include "data-logic.nsh"

Var PdPick
Var PdDlg
Var PdR0
Var PdR1
Var PdR2
Var PdR3
Var PdRNone
Var PdChk

; Eine Zeile der Seite: Auswahlknopf mit Pfad, darunter Version, letzte Änderung, Größe. $R7 = y (u), wird erhöht.
!macro PD_FIND_ROW I
  ${If} $PdFindCount > ${I}
    ReadINIStr $1 $PdFindIni "f${I}" "path"
    ReadINIStr $2 $PdFindIni "f${I}" "ver"
    ReadINIStr $3 $PdFindIni "f${I}" "time"
    ReadINIStr $4 $PdFindIni "f${I}" "size"
    ${NSD_CreateRadioButton} 0 "$R7u" 100% 11u "$1"
    Pop $PdR${I}
    ${If} ${I} == 0
      ${NSD_AddStyle} $PdR${I} ${WS_GROUP}
    ${EndIf}
    IntOp $R7 $R7 + 11
    ${NSD_CreateLabel} 12u "$R7u" -12u 9u "$(STR_FindVersion) $2 · $(STR_FindChanged) $3 · $4"
    Pop $0
    IntOp $R7 $R7 + 11
  ${Else}
    StrCpy $PdR${I} ""
  ${EndIf}
!macroend

Function PdFindPage
  ${If} ${Silent}
    StrCpy $PdTakeSrc ""
    Abort
  ${EndIf}
  Call PdSearch
  ${If} $PdFindCount == 0
    StrCpy $PdTakeSrc ""
    StrCpy $PdPick ""
    Abort
  ${EndIf}
  !insertmacro MUI_HEADER_TEXT "$(STR_FindTitle)" "$(STR_FindSub)"
  nsDialogs::Create 1018
  Pop $PdDlg
  ${If} $PdDlg == error
    Abort
  ${EndIf}
  ${NSD_CreateLabel} 0 0 100% 20u "$(STR_FindIntro)"
  Pop $0
  StrCpy $R7 22
  !insertmacro PD_FIND_ROW 0
  !insertmacro PD_FIND_ROW 1
  !insertmacro PD_FIND_ROW 2
  !insertmacro PD_FIND_ROW 3
  ${NSD_CreateRadioButton} 0 "$R7u" 100% 11u "$(STR_FindNone)"
  Pop $PdRNone
  IntOp $R7 $R7 + 14
  StrCpy $PdChk ""
  ${If} $PdTargetData == "1"
    ${NSD_CreateLabel} 0 "$R7u" 100% 18u "$(STR_FindTargetHas) $PdTarget"
    Pop $0
    IntOp $R7 $R7 + 18
    ${NSD_CreateCheckbox} 0 "$R7u" 100% 11u "$(STR_FindReplace)"
    Pop $PdChk
  ${EndIf}
  ; Auswahl: frühere Wahl (Zurück), sonst neuester Fund bei leerem Ziel, sonst „Nicht übernehmen“
  ${If} $PdPick == ""
    ${If} $PdTargetData == "1"
      StrCpy $PdPick "none"
    ${Else}
      Call PdNewest
      StrCpy $PdPick $0
    ${EndIf}
  ${EndIf}
  ${If} $PdPick == "none"
  ${OrIf} $PdPick >= $PdFindCount
    ${NSD_Check} $PdRNone
  ${Else}
    ${If} $PdPick == 0
      ${NSD_Check} $PdR0
    ${ElseIf} $PdPick == 1
      ${NSD_Check} $PdR1
    ${ElseIf} $PdPick == 2
      ${NSD_Check} $PdR2
    ${Else}
      ${NSD_Check} $PdR3
    ${EndIf}
    ${If} $PdChk != ""
    ${AndIf} $PdTakeSrc != ""
      ${NSD_Check} $PdChk
    ${EndIf}
  ${EndIf}
  nsDialogs::Show
FunctionEnd

!macro PD_FIND_PICKED I
  ${If} $PdR${I} != ""
    ${NSD_GetState} $PdR${I} $0
    ${If} $0 == ${BST_CHECKED}
      StrCpy $PdPick ${I}
      ReadINIStr $PdTakeSrc $PdFindIni "f${I}" "path"
    ${EndIf}
  ${EndIf}
!macroend

Function PdFindLeave
  StrCpy $PdPick "none"
  StrCpy $PdTakeSrc ""
  !insertmacro PD_FIND_PICKED 0
  !insertmacro PD_FIND_PICKED 1
  !insertmacro PD_FIND_PICKED 2
  !insertmacro PD_FIND_PICKED 3
  ${If} $PdTakeSrc != ""
  ${AndIf} $PdTargetData == "1"
    ${NSD_GetState} $PdChk $0
    ${If} $0 != ${BST_CHECKED}
      MessageBox MB_OK|MB_ICONINFORMATION "$(STR_FindNeedReplace)"
      Abort
    ${EndIf}
  ${EndIf}
FunctionEnd

; Version $0/$1 (GetDLLVersion) als Text → $2.
!macro PD_VER_TEXT
  IntOp $2 $0 >> 16
  IntOp $2 $2 & 0xFFFF
  IntOp $3 $0 & 0xFFFF
  IntOp $4 $1 >> 16
  IntOp $4 $4 & 0xFFFF
  StrCpy $2 "$2.$3.$4"
!macroend

; Komponente in die Übersicht: ${SEC} gewählt?, $9 = schon installiert ("1"/""). Hängt an $R9 an.
!macro PD_OV_COMP SEC
  SectionGetText ${SEC} $8
  ${If} ${SectionIsSelected} ${SEC}
    ${If} $9 == "1"
      StrCpy $R9 "$R9$8: $(STR_StUpd)$\r$\n"
    ${Else}
      StrCpy $R9 "$R9$8: $(STR_StNew)$\r$\n"
    ${EndIf}
  ${ElseIf} $9 == "1"
    StrCpy $R9 "$R9$8: $(STR_StKept)$\r$\n"
  ${EndIf}
!macroend

; Übersicht direkt vor dem Installieren: Art (neu/Update/gleich/Downgrade), Zielordner, Datenordner, Sicherung,
; Übernahme, Komponenten. Ändern über „Zurück“.
Function PdOverviewPage
  ${If} ${Silent}
    Abort
  ${EndIf}
  Call PdTargetState
  !insertmacro MUI_HEADER_TEXT "$(STR_OvTitle)" "$(STR_OvSub)"
  nsDialogs::Create 1018
  Pop $PdDlg
  ${If} $PdDlg == error
    Abort
  ${EndIf}
  ; Art
  StrCpy $5 ""
  StrCpy $6 "Lite"
  ${If} ${FileExists} "$INSTDIR\paneldeck.exe"
    StrCpy $5 "?"
    ClearErrors
    GetDLLVersion "$INSTDIR\paneldeck.exe" $0 $1
    ${IfNot} ${Errors}
      !insertmacro PD_VER_TEXT
      StrCpy $5 $2
    ${EndIf}
    ${If} ${FileExists} "$INSTDIR\langpack\tools\*.*"
      StrCpy $6 "Full"
    ${EndIf}
  ${EndIf}
  StrCpy $7 "Lite"
!ifdef LANGPACK
  ${If} ${SectionIsSelected} ${SecPack}
    StrCpy $7 "Full"
  ${EndIf}
!endif
  ${If} ${FileExists} "$INSTDIR\langpack\tools\*.*"
    StrCpy $7 "Full"
  ${EndIf}
  StrCpy $R8 ""
  ${If} $5 == ""
    StrCpy $R0 "$(STR_OvNew) ${VERSION} ($7)"
  ${Else}
    ${VersionCompare} "$5" "${VERSION}" $0
    ${If} $0 == 1
      StrCpy $R0 "$(STR_OvDowngrade) $5 ($6) $(STR_OvTo) ${VERSION} ($7)"
      StrCpy $R8 "$(STR_OvDowngradeWarn)"
    ${ElseIf} $0 == 0
      StrCpy $R0 "$(STR_OvReinstall) ${VERSION} ($7)"
    ${Else}
      StrCpy $R0 "$(STR_OvUpdate) $5 ($6) $(STR_OvTo) ${VERSION} ($7)"
    ${EndIf}
  ${EndIf}
  ; Datenordner und Sicherung
  ${If} ${FileExists} "$PdTarget\*.*"
    ${GetSize} "$PdTarget" "/S=0K" $0 $1 $2
    StrCpy $R0 $R0
    Push $R0
    StrCpy $R0 $0
    Call PdFmtKB
    StrCpy $R2 "$(STR_OvData) $PdTarget ($R1)"
    Pop $R0
    StrCpy $R3 "$(STR_OvBackup) ${BACKUP_ROOT}\…-pre-${VERSION}"
  ${Else}
    StrCpy $R2 "$(STR_OvData) $PdTarget ($(STR_OvDataNew))"
    StrCpy $R3 "$(STR_OvNoBackup)"
  ${EndIf}
  StrCpy $R4 ""
  ${If} $PdTakeSrc != ""
    StrCpy $R4 "$(STR_OvTake) $PdTakeSrc"
  ${EndIf}
  ; Komponenten
  StrCpy $R9 ""
  StrCpy $9 ""
  ${If} ${FileExists} "$INSTDIR\paneldeck.exe"
    StrCpy $9 "1"
  ${EndIf}
  !insertmacro PD_OV_COMP ${SecMain}
!ifdef LANGPACK
  StrCpy $9 ""
  ${If} ${FileExists} "$INSTDIR\langpack\tools\*.*"
    StrCpy $9 "1"
  ${EndIf}
  !insertmacro PD_OV_COMP ${SecPack}
!endif
!ifdef LLAMACPP
  StrCpy $9 ""
  ${If} ${FileExists} "$INSTDIR\llamacpp\cpu\llama-server.exe"
  ${OrIf} ${FileExists} "$INSTDIR\llamacpp\vulkan\llama-server.exe"
    StrCpy $9 "1"
  ${EndIf}
  !insertmacro PD_OV_COMP ${SecLlama}
!endif
!ifdef SDCPP
  StrCpy $9 ""
  ${If} ${FileExists} "$INSTDIR\sdcpp\cpu\sd-server.exe"
  ${OrIf} ${FileExists} "$INSTDIR\sdcpp\vulkan\sd-server.exe"
    StrCpy $9 "1"
  ${EndIf}
  !insertmacro PD_OV_COMP ${SecSd}
!endif
  StrCpy $9 ""
  ${If} ${FileExists} "$DESKTOP\Paneldeck.lnk"
    StrCpy $9 "1"
  ${EndIf}
  !insertmacro PD_OV_COMP ${SecDesktop}
  ReadRegStr $0 HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Paneldeck"
  StrCpy $9 ""
  ${If} $0 != ""
    StrCpy $9 "1"
  ${EndIf}
  !insertmacro PD_OV_COMP ${SecAutostart}
  ReadRegStr $0 HKCU "Software\Classes\Directory\shell\Paneldeck\command" ""
  StrCpy $9 ""
  ${If} $0 != ""
    StrCpy $9 "1"
  ${EndIf}
  !insertmacro PD_OV_COMP ${SecContext}
  ; Anzeige
  ${NSD_CreateLabel} 0 0 100% 11u "$R0"
  Pop $0
  CreateFont $1 "$(^Font)" "$(^FontSize)" 700
  SendMessage $0 ${WM_SETFONT} $1 0
  StrCpy $R7 12
  ${If} $R8 != ""
    ${NSD_CreateLabel} 0 "$R7u" 100% 18u "$R8"
    Pop $0
    SetCtlColors $0 0xA00000 transparent
    IntOp $R7 $R7 + 19
  ${EndIf}
  ${NSD_CreateLabel} 0 "$R7u" 100% 9u "$(STR_OvTarget) $INSTDIR"
  Pop $0
  IntOp $R7 $R7 + 10
  ${NSD_CreateLabel} 0 "$R7u" 100% 17u "$R2"
  Pop $0
  IntOp $R7 $R7 + 18
  ${If} $R4 != ""
    ${NSD_CreateLabel} 0 "$R7u" 100% 17u "$R4"
    Pop $0
    IntOp $R7 $R7 + 18
  ${EndIf}
  ${NSD_CreateLabel} 0 "$R7u" 100% 17u "$R3"
  Pop $0
  IntOp $R7 $R7 + 18
  ${NSD_CreateLabel} 0 "$R7u" 100% 9u "$(STR_OvComps)"
  Pop $0
  IntOp $R7 $R7 + 10
  ; Rest bis über die letzte Zeile (Seite ca. 140u hoch, „Zurück“-Hinweis unten)
  IntOp $1 128 - $R7
  ${If} $1 < 20
    StrCpy $1 20
  ${EndIf}
  ${NSD_CreateLabel} 12u "$R7u" -12u "$1u" "$R9"
  Pop $0
  ${NSD_CreateLabel} 0 -10u 100% 10u "$(STR_OvBack)"
  Pop $0
  nsDialogs::Show
FunctionEnd
