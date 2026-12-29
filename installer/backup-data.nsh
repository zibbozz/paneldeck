; Sicherung des Datenordners (3.5.1, erweitert in 3.5.2/#472). Eingebunden von paneldeck.nsi; braucht LogicLib.nsh,
; FileFunc.nsh, TextFunc.nsh und VERSION.
;
; BackupDataDir (Installer, als Erstes in SecMain, vor jeder Änderung im Programmverzeichnis): Liegt im Zielverzeichnis ein
; Datenordner paneldeck-data\, wird er nach %LOCALAPPDATA%\Paneldeck-Backups\<JJJJ-MM-TT_HHMMSS>-pre-<version>\ KOPIERT
; (nie verschoben: die neue Version soll mit den Daten starten). Der Datenordner selbst wird nicht verändert. Den Ordner
; Paneldeck-Backups fassen Installer und Deinstaller sonst nie an (nichts wird dort gelöscht – außer der eben selbst
; angelegten, halben Kopie, wenn die Sicherung scheitert). Jeder Eintrag oben im Datenordner wird einzeln kopiert;
; instance.lock (leer, von einem laufenden Hub gesperrt) wird übersprungen. Ist der Datenordner nicht lesbar oder fehlen
; der Kopie die Erkennungsdateien (settings.json, state.json, paneldeck.db), die er hat, gilt die Sicherung als
; gescheitert. Scheitert sie (Platz, Rechte, gesperrte Datei), bricht das Setup ab, bevor es etwas ändert – mit Meldung,
; im stillen Modus (/S, Selbst-Update) ohne Meldung und mit Exit-Code 2.
;
; /BACKUPDONE="<ordner>" (#472, vom Selbst-Update): Paneldeck hat schon eine Komplett-Sicherung angelegt; der Installer
; kopiert dann nicht noch einmal – aber nur im stillen Modus ohne Übernahme, wenn es die Sicherung wirklich gibt
; (paneldeck-backup.json darin) und sie zu genau diesem Datenordner gehört (erste Zeile von source.txt im Ordner darüber =
; $INSTDIR\paneldeck-data). Sonst sichert er selbst wie bisher.
;
; un.PdCopyData (Deinstaller, #472): dieselbe Kopie mit der Endung -pre-uninstall, bevor „Daten löschen“ den Datenordner
; entfernt (scheitert sie, bleibt der Datenordner). PdDataBusy / un.PdDataBusy: läuft Paneldeck auf diesem Datenordner
; (oder einem Profil darin)? Dann übernimmt der Installer nichts und der Deinstaller sichert und löscht nichts.
;
; BACKUP_ROOT ist nur für Tests überschreibbar (-DBACKUP_ROOT=...).
!ifndef BACKUP_ROOT
  !define BACKUP_ROOT "$LOCALAPPDATA\Paneldeck-Backups"
!endif

; Ein- und Ausgaben von PdCopyData (Variablen gelten in Installer und Deinstaller getrennt).
Var PdBkSuffix
Var PdBkDest
Var PdBkFail
; Ausgabe von PdDataBusy: "" oder die gesperrte instance.lock.
Var PdBusy
; Auf der Seite „Daten gefunden“ gewählter Ordner (#472, data-logic.nsh); hier deklariert, weil PdBackupDone ihn prüft.
Var PdTakeSrc

; Ordner DIR mit Paneldeck-Daten (settings.json, state.json oder paneldeck.db)? → OUT = "1" oder "".
!macro PD_HAS_DATA DIR OUT
  StrCpy ${OUT} ""
  ${If} ${FileExists} "${DIR}\settings.json"
  ${OrIf} ${FileExists} "${DIR}\state.json"
  ${OrIf} ${FileExists} "${DIR}\paneldeck.db"
    StrCpy ${OUT} "1"
  ${EndIf}
!macroend

; Läuft eine Paneldeck-Instanz auf $INSTDIR\paneldeck-data oder einem Profil darin (profiles\<name>)? Eine laufende
; Instanz sperrt ihre instance.lock mit LockFileEx (Rust File::try_lock) – hier derselbe Versuch, sofort wieder
; freigegeben. Lässt sich eine vorhandene instance.lock nicht öffnen, gilt sie ebenfalls als gesperrt.
; → $PdBusy = "" (keine läuft) oder der Pfad der gesperrten instance.lock.
!macro PD_DATA_BUSY_FUNC UN
; $R0 = instance.lock → $R1 = "1" gesperrt, sonst "". Benutzt $R2-$R4.
Function ${UN}PdLockBusy
  StrCpy $R1 ""
  ${If} ${FileExists} "$R0"
    System::Call 'kernel32::CreateFileW(w R0, i 0x40000000, i 7, p 0, i 3, i 0x80, p 0) p .R2'
    ${If} $R2 == -1
    ${OrIf} $R2 == 0
      StrCpy $R1 "1"
    ${Else}
      System::Call '*(p 0, p 0, i 0, i 0, p 0) p .R3'
      System::Call 'kernel32::LockFileEx(p R2, i 3, i 0, i -1, i -1, p R3) i .R4'
      ${If} $R4 == 0
        StrCpy $R1 "1"
      ${Else}
        System::Call 'kernel32::UnlockFileEx(p R2, i 0, i -1, i -1, p R3)'
      ${EndIf}
      System::Free $R3
      System::Call 'kernel32::CloseHandle(p R2)'
    ${EndIf}
  ${EndIf}
FunctionEnd

Function ${UN}PdDataBusy
  Push $R0
  Push $R1
  Push $R2
  Push $R3
  Push $R4
  Push $R5
  Push $R6
  StrCpy $PdBusy ""
  StrCpy $R0 "$INSTDIR\paneldeck-data\instance.lock"
  Call ${UN}PdLockBusy
  ${If} $R1 == "1"
    StrCpy $PdBusy $R0
  ${Else}
    ClearErrors
    FindFirst $R5 $R6 "$INSTDIR\paneldeck-data\profiles\*.*"
    ${IfNot} ${Errors}
      ${DoWhile} $R6 != ""
        ${If} $R6 != "."
        ${AndIf} $R6 != ".."
          StrCpy $R0 "$INSTDIR\paneldeck-data\profiles\$R6\instance.lock"
          Call ${UN}PdLockBusy
          ${If} $R1 == "1"
            StrCpy $PdBusy $R0
            ${Break}
          ${EndIf}
        ${EndIf}
        ClearErrors
        FindNext $R5 $R6
      ${Loop}
      FindClose $R5
    ${EndIf}
  ${EndIf}
  ${If} $PdBusy != ""
    DetailPrint "paneldeck-data: in use ($PdBusy)"
  ${EndIf}
  ClearErrors
  Pop $R6
  Pop $R5
  Pop $R4
  Pop $R3
  Pop $R2
  Pop $R1
  Pop $R0
FunctionEnd
!macroend
!insertmacro PD_DATA_BUSY_FUNC ""
!insertmacro PD_DATA_BUSY_FUNC "un."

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
    ${If} ${Errors}
      ; Datenordner nicht lesbar: nie eine leere Kopie als Sicherung gelten lassen
      StrCpy $9 "$INSTDIR\paneldeck-data"
    ${Else}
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
    ; Hatte der Datenordner Paneldeck-Daten, muss die Kopie sie auch haben
    ${If} $9 == ""
      !insertmacro PD_HAS_DATA "$INSTDIR\paneldeck-data" $0
      !insertmacro PD_HAS_DATA "$8" $1
      ${If} $0 == "1"
      ${AndIf} $1 != "1"
        StrCpy $9 "$8"
      ${EndIf}
    ${EndIf}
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
  ; Nur im stillen Selbst-Update ohne Übernahme: Paneldecks Komplett-Sicherung lässt profiles\, backups\ u. a. aus –
  ; ersetzt eine Übernahme das Ziel, sichert der Installer selbst alles.
  ${IfNot} ${Errors}
  ${AndIf} ${Silent}
  ${AndIf} $PdTakeSrc == ""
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
  Push $1
  Push $2
  ${If} ${FileExists} "$INSTDIR\paneldeck-data\*.*"
    Call PdBackupDone
    ${If} $0 != "1"
      StrCpy $PdBkSuffix "-pre-${VERSION}"
      Call PdCopyData
      ${If} $PdBkFail != ""
        ; Die halbe Kopie weg (sonst stünde sie in Paneldecks Liste als Sicherung vor dem Update) – nur den eben selbst
        ; angelegten Ordner direkt unter der Sicherungswurzel.
        StrLen $1 "${BACKUP_ROOT}\"
        StrCpy $2 $PdBkDest $1
        StrLen $0 $PdBkDest
        ${If} $2 == "${BACKUP_ROOT}\"
        ${AndIf} $0 > $1
          RMDir /r "$PdBkDest"
        ${EndIf}
        MessageBox MB_OK|MB_ICONSTOP "$(STR_BackupFail)$\n$\n$PdBkFail" /SD IDOK
        SetErrorLevel 2
        Quit
      ${EndIf}
    ${EndIf}
  ${EndIf}
  ClearErrors
  Pop $2
  Pop $1
  Pop $0
FunctionEnd
