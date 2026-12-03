; Sicherung des Datenordners vor dem Überinstallieren (3.5.1). Eingebunden von paneldeck.nsi; braucht LogicLib.nsh,
; FileFunc.nsh und VERSION. Aufruf als Erstes in SecMain, vor jeder Änderung im Programmverzeichnis.
;
; Liegt im Zielverzeichnis ein Datenordner paneldeck-data\, wird er nach
; %LOCALAPPDATA%\Paneldeck-Backups\<JJJJ-MM-TT_HHMMSS>-pre-<version>\ KOPIERT (nie verschoben: die neue Version soll mit
; den Daten starten). Der Datenordner selbst wird nicht verändert. Den Ordner Paneldeck-Backups fassen Installer und
; Deinstaller sonst nie an (nichts wird dort gelöscht). Jeder Eintrag oben im Datenordner wird einzeln kopiert;
; instance.lock (leer, von einem laufenden Hub gesperrt) wird übersprungen. Scheitert die Sicherung (Platz, Rechte,
; gesperrte Datei), bricht das Setup ab, bevor es etwas ändert – mit Meldung, im stillen Modus (/S, Selbst-Update) ohne
; Meldung und mit Exit-Code 2. BACKUP_ROOT ist nur für Tests überschreibbar (-DBACKUP_ROOT=...).
!ifndef BACKUP_ROOT
  !define BACKUP_ROOT "$LOCALAPPDATA\Paneldeck-Backups"
!endif
Function BackupDataDir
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
  ${If} ${FileExists} "$INSTDIR\paneldeck-data\*.*"
    ${GetTime} "" "L" $0 $1 $2 $3 $4 $5 $6
    StrCpy $7 "${BACKUP_ROOT}\$2-$1-$0_$4$5$6-pre-${VERSION}"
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
      MessageBox MB_OK|MB_ICONSTOP "$(STR_BackupFail)$\n$\n$9$\n$\n-> $8" /SD IDOK
      SetErrorLevel 2
      Quit
    ${EndIf}
  ${EndIf}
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
