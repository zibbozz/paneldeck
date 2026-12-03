; Sicherung des Datenordners (3.5.1, erweitert in 3.5.2/#472). Eingebunden von paneldeck.nsi; braucht LogicLib.nsh,
; FileFunc.nsh, TextFunc.nsh und VERSION.
;
; BackupDataDir (Installer, als Erstes in SecMain, vor jeder Änderung im Programmverzeichnis): Liegt im Zielverzeichnis ein
; Datenordner paneldeck-data\, wird er nach %LOCALAPPDATA%\Paneldeck-Backups\<JJJJ-MM-TT_HHMMSS>-pre-<version>\ KOPIERT
; (nie verschoben: die neue Version soll mit den Daten starten). Der Datenordner selbst wird nicht verändert. Den Ordner
; Paneldeck-Backups fassen Installer und Deinstaller sonst nie an (nichts wird dort gelöscht). Jeder Eintrag oben im
; Datenordner wird einzeln kopiert; instance.lock (leer, von einem laufenden Hub gesperrt) wird übersprungen. Scheitert
; die Sicherung (Platz, Rechte, gesperrte Datei), bricht das Setup ab, bevor es etwas ändert – mit Meldung, im stillen
; Modus (/S, Selbst-Update) ohne Meldung und mit Exit-Code 2.
;
; /BACKUPDONE="<ordner>" (#472, vom Selbst-Update): Paneldeck hat schon eine Komplett-Sicherung angelegt; der Installer
; kopiert dann nicht noch einmal – aber nur, wenn es die Sicherung wirklich gibt (paneldeck-backup.json darin) und sie zu
; genau diesem Datenordner gehört (erste Zeile von source.txt im Ordner darüber = $INSTDIR\paneldeck-data). Sonst sichert
; er selbst wie bisher.
;
; un.PdCopyData (Deinstaller, #472): dieselbe Kopie mit der Endung -pre-uninstall, bevor „Daten löschen“ den Datenordner
; entfernt (scheitert sie, bleibt der Datenordner).
;
; BACKUP_ROOT ist nur für Tests überschreibbar (-DBACKUP_ROOT=...).
!ifndef BACKUP_ROOT
  !define BACKUP_ROOT "$LOCALAPPDATA\Paneldeck-Backups"
!endif

; Ein- und Ausgaben von PdCopyData (Variablen gelten in Installer und Deinstaller getrennt).
Var PdBkSuffix
Var PdBkDest
Var PdBkFail

; Kopie von $INSTDIR\paneldeck-data nach ${BACKUP_ROOT}\<zeit>$PdBkSuffix. Danach: $PdBkDest = Zielordner,
; $PdBkFail = leer (gut) oder der Pfad, an dem es scheiterte.
!macro PD_COPY_DATA_FUNC UN
Function ${UN}PdCopyData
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
  ${GetTime} "" "L" $0 $1 $2 $3 $4 $5 $6
  StrCpy $7 "${BACKUP_ROOT}\$2-$1-$0_$4$5$6$PdBkSuffix"
  ; Namensgleichheit (zwei Läufe in derselben Sekunde): Zähler anhängen, nie in eine vorhandene Sicherung schreiben
  StrCpy $8 $7
  StrCpy $9 2
  ${DoWhile} ${FileExists} "$8"
    StrCpy $8 "$7-$9"
    IntOp $9 $9 + 1
  ${Loop}
  StrCpy $9 ""
  ClearErrors
  CreateDirectory "$8"
  ${If} ${Errors}
  ${OrIfNot} ${FileExists} "$8\*.*"
    StrCpy $9 "$8"
  ${Else}
    DetailPrint "paneldeck-data -> $8"
    ClearErrors
    FindFirst $0 $1 "$INSTDIR\paneldeck-data\*.*"
    ${DoWhile} $1 != ""
      ${If} $1 != "."
      ${AndIf} $1 != ".."
      ${AndIf} $1 != "instance.lock"
        ClearErrors
        CopyFiles /SILENT "$INSTDIR\paneldeck-data\$1" "$8"
        ${If} ${Errors}
        ${OrIfNot} ${FileExists} "$8\$1"
          StrCpy $9 "$INSTDIR\paneldeck-data\$1"
          ${Break}
        ${EndIf}
      ${EndIf}
      ClearErrors
      FindNext $0 $1
    ${Loop}
    FindClose $0
  ${EndIf}
  ${If} $9 != ""
    DetailPrint "paneldeck-data: backup failed ($9)"
  ${EndIf}
  StrCpy $PdBkDest $8
  StrCpy $PdBkFail $9
  ClearErrors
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
!macroend
!insertmacro PD_COPY_DATA_FUNC ""
!insertmacro PD_COPY_DATA_FUNC "un."

; Hat Paneldeck schon gesichert (/BACKUPDONE, siehe oben)? $0 = "1" ja, sonst "".
Function PdBackupDone
  Push $1
  Push $2
  Push $3
  Push $4
  StrCpy $0 ""
  ${GetParameters} $1
  ClearErrors
  ${GetOptions} $1 "/BACKUPDONE=" $2
  ${IfNot} ${Errors}
  ${AndIf} $2 != ""
  ${AndIf} ${FileExists} "$2\paneldeck-backup.json"
    ${GetParent} "$2" $3
    ClearErrors
    FileOpen $4 "$3\source.txt" r
    ${IfNot} ${Errors}
      FileRead $4 $1
      FileClose $4
      ${TrimNewLines} "$1" $1
      ; StrCmp vergleicht ohne Groß-/Kleinschreibung (wie Windows-Pfade)
      ${If} $1 == "$INSTDIR\paneldeck-data"
        StrCpy $0 "1"
        DetailPrint "paneldeck-data: already backed up by Paneldeck ($2)"
      ${EndIf}
    ${EndIf}
  ${EndIf}
  ClearErrors
  Pop $4
  Pop $3
  Pop $2
  Pop $1
FunctionEnd

Function BackupDataDir
  Push $0
  ${If} ${FileExists} "$INSTDIR\paneldeck-data\*.*"
    Call PdBackupDone
    ${If} $0 != "1"
      StrCpy $PdBkSuffix "-pre-${VERSION}"
      Call PdCopyData
      ${If} $PdBkFail != ""
        MessageBox MB_OK|MB_ICONSTOP "$(STR_BackupFail)$\n$\n$PdBkFail$\n$\n-> $PdBkDest" /SD IDOK
        SetErrorLevel 2
        Quit
      ${EndIf}
    ${EndIf}
  ${EndIf}
  ClearErrors
  Pop $0
FunctionEnd
