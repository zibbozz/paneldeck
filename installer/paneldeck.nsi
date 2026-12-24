; Paneldeck – Setup (pro Benutzer, ohne Administratorrechte)
; Aufruf: makensis -DVERSION=0.15.0 -DEXE=pfad\paneldeck.exe -DOUTFILE=Paneldeck-Setup-0.15.0.exe installer/paneldeck.nsi
Unicode true
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "Sections.nsh"
!include "FileFunc.nsh"
!include "StrFunc.nsh"
!include "TextFunc.nsh"
!include "WordFunc.nsh"
!include "nsDialogs.nsh"
; StrFunc: Funktion einmal außerhalb von Functions deklarieren (für /WITH= in .onInit und die Suche nach Datenordnern,
; data-finder.nsh – die braucht sie immer)
!ifdef LLAMACPP
  !define HAS_COMPONENTS
!endif
!ifdef LANGPACK
  !ifndef HAS_COMPONENTS
    !define HAS_COMPONENTS
  !endif
!endif
; stable-diffusion.cpp (#483, ab 3.10.0): nur im Full-Installer (-DFULL -DSDCPP=<ordner>, tools/release.sh)
!ifdef SDCPP
  !ifndef FULL
    !error "-DSDCPP gibt es nur im Full-Installer (-DFULL)"
  !endif
  !ifndef HAS_COMPONENTS
    !define HAS_COMPONENTS
  !endif
!endif
${StrStr}

!ifndef VERSION
  !define VERSION "0.0.0"
!endif
!ifndef EXE
  !define EXE "target\x86_64-pc-windows-gnu\release\paneldeck.exe"
!endif
!ifndef OUTFILE
  !define OUTFILE "Paneldeck-Setup-${VERSION}.exe"
!endif
; Mitgelieferte ConPTY (conpty.dll + OpenConsole.exe, geprüft von tools/fetch-conpty.ps1)
!ifndef CONPTY_DIR
  !define CONPTY_DIR "..\dist\conpty"
!endif
; Eigener Sprachserver paneldeck-ls (#368, Grundpaket seit 3.5.0: neben paneldeck.exe, in Lite und Full): -DLS_EXE=<pfad>.
; Ohne -DLS_EXE (Probe-Installer, alte Aufrufe) fehlt er; release.sh übergibt ihn immer.
; Windows-11-Kontextmenü (#525): -DSHELL_DIR=<ordner mit paneldeck_shell.dll und paneldeck-shell.msix> (unsigniert, von
; tools/build-shell-package.ps1). Die Dateien tun nichts, bis der Nutzer „Im ersten Windows-11-Menü“ einschaltet (dann signiert
; und registriert Paneldeck das Paket nur für ihn). Ohne -DSHELL_DIR fehlen sie (nur das klassische Menü).

; Programmdatei ersetzen, auch wenn Paneldeck läuft: die laufende paneldeck.exe, eine geladene conpty.dll bzw. laufende
; OpenConsole.exe (je Terminal eine) lassen sich nicht überschreiben, aber umbenennen. Die bisherige wird zu NAME.old;
; ist eine ältere NAME.old noch in Benutzung, wird sie unter einem freien Namen NAME.old.<n> beiseitegelegt. Scheitert das
; Schreiben, kommt die bisherige Datei zurück an ihren Platz (nie eine halbe Installation). Der neue Hub löscht alle
; NAME.old* nach seinem ersten Frame; was dann noch läuft, beim nächsten Start (/REBOOTOK nur als Zusatz).
!macro InstallBusyFile SRC NAME
  Delete "$INSTDIR\${NAME}.old"
  ${If} ${FileExists} "$INSTDIR\${NAME}.old"
    StrCpy $R8 1
    ${DoWhile} ${FileExists} "$INSTDIR\${NAME}.old.$R8"
      IntOp $R8 $R8 + 1
    ${Loop}
    Rename "$INSTDIR\${NAME}.old" "$INSTDIR\${NAME}.old.$R8"
    Delete /REBOOTOK "$INSTDIR\${NAME}.old.$R8"
  ${EndIf}
  ${If} ${FileExists} "$INSTDIR\${NAME}"
    Rename "$INSTDIR\${NAME}" "$INSTDIR\${NAME}.old"
  ${EndIf}
  ClearErrors
  File "/oname=${NAME}" "${SRC}"
  ${If} ${Errors}
    Delete "$INSTDIR\${NAME}"
    Rename "$INSTDIR\${NAME}.old" "$INSTDIR\${NAME}"
    MessageBox MB_OK|MB_ICONSTOP "${NAME} konnte nicht geschrieben werden. / Could not write ${NAME}." /SD IDOK
    Abort
  ${EndIf}
  Delete /REBOOTOK "$INSTDIR\${NAME}.old"
!macroend

; Ist eine Programmdatei der stable-diffusion.cpp-Komponente gesperrt (läuft sie)? Setzt $R8 auf "busy" (#483).
!macro SdBusyFile REL
  ${If} ${FileExists} "$INSTDIR\sdcpp\${REL}"
    ClearErrors
    FileOpen $R7 "$INSTDIR\sdcpp\${REL}" a
    ${If} ${Errors}
      StrCpy $R8 "busy"
    ${Else}
      FileClose $R7
    ${EndIf}
  ${EndIf}
!macroend

Name "Paneldeck ${VERSION}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\Paneldeck"
InstallDirRegKey HKCU "Software\Paneldeck" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
BrandingText "Paneldeck ${VERSION}"

; Symbole und Bilder (#473, Variante B): Setup mit Paket-Abzeichen (Full mit eigenem), Deinstaller mit eigenem Abzeichen;
; Kopfbild und Willkommensseite (Full mit eigener Variante).
!ifdef FULL
  !define MUI_ICON "..\assets\setup-full.ico"
  !define MUI_WELCOMEFINISHPAGE_BITMAP "images\welcome-full.bmp"
!else
  !define MUI_ICON "..\assets\setup.ico"
  !define MUI_WELCOMEFINISHPAGE_BITMAP "images\welcome.bmp"
!endif
!define MUI_UNICON "..\assets\uninstall.ico"
!define MUI_UNWELCOMEFINISHPAGE_BITMAP "images\welcome.bmp"
!define MUI_HEADERIMAGE
!define MUI_HEADERIMAGE_BITMAP "images\header.bmp"
!define MUI_HEADERIMAGE_UNBITMAP "images\header.bmp"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN "$INSTDIR\paneldeck.exe"
!define MUI_FINISHPAGE_RUN_TEXT "$(STR_RunNow)"
; Sprachauswahl beim Start (Englisch = Vorgabe/Fallback, Deutsch wird auf deutschen Systemen vorausgewählt); die Wahl merkt sich
; der Deinstaller. Im stillen Modus (/S) erscheint kein Dialog.
!define MUI_LANGDLL_ALWAYSSHOW
!define MUI_LANGDLL_REGISTRY_ROOT HKCU
!define MUI_LANGDLL_REGISTRY_KEY "Software\Paneldeck"
!define MUI_LANGDLL_REGISTRY_VALUENAME "InstallerLanguage"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_LICENSE "..\LICENSE"
!insertmacro MUI_PAGE_COMPONENTS
!ifdef LANGPACK
; Zweite Lizenzseite (Lizenzen der Werkzeuge des Sprachpakets) nur, wenn die Komponente angehakt ist (#368).
!define MUI_PAGE_CUSTOMFUNCTION_PRE PackLicensePre
!define MUI_PAGE_HEADER_TEXT "$(STR_PackLicTitle)"
!define MUI_PAGE_HEADER_SUBTEXT "$(STR_PackLicSub)"
!insertmacro MUI_PAGE_LICENSE "${LANGPACK}\LICENSES.txt"
!endif
!ifdef LLAMACPP
; Zweite Lizenzseite (Lizenzen der llama.cpp-Komponente) nur, wenn die Komponente angehakt ist (#404).
!define MUI_PAGE_CUSTOMFUNCTION_PRE LlamaLicensePre
!define MUI_PAGE_HEADER_TEXT "$(STR_LlamaLicTitle)"
!define MUI_PAGE_HEADER_SUBTEXT "$(STR_LlamaLicSub)"
!insertmacro MUI_PAGE_LICENSE "${LLAMACPP}\LICENSES.txt"
!endif
!ifdef SDCPP
; Zweite Lizenzseite (Lizenzen der stable-diffusion.cpp-Komponente) nur, wenn die Komponente angehakt ist (#483).
!define MUI_PAGE_CUSTOMFUNCTION_PRE SdLicensePre
!define MUI_PAGE_HEADER_TEXT "$(STR_SdLicTitle)"
!define MUI_PAGE_HEADER_SUBTEXT "$(STR_SdLicSub)"
!insertmacro MUI_PAGE_LICENSE "${SDCPP}\LICENSES.txt"
!endif
!insertmacro MUI_PAGE_DIRECTORY
; #472: Paneldeck-Daten an anderen Orten (übernehmen = kopieren) und Übersicht direkt vor dem Installieren (data-finder.nsh)
Page custom PdFindPage PdFindLeave
Page custom PdOverviewPage
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
; #472: „Daten löschen“ als nicht angehakte Komponente des Deinstallers (vorher wird gesichert)
!insertmacro MUI_UNPAGE_COMPONENTS
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "German"

LangString STR_RunNow ${LANG_ENGLISH} "Start Paneldeck now"
LangString STR_RunNow ${LANG_GERMAN} "Paneldeck jetzt starten"
LangString NAME_Main ${LANG_ENGLISH} "Paneldeck (required)"
LangString NAME_Main ${LANG_GERMAN} "Paneldeck (erforderlich)"
LangString NAME_Desktop ${LANG_ENGLISH} "Desktop shortcut"
LangString NAME_Desktop ${LANG_GERMAN} "Desktop-Verknüpfung"
LangString NAME_Auto ${LANG_ENGLISH} "Start with Windows (minimized in the tray)"
LangString NAME_Auto ${LANG_GERMAN} "Mit Windows starten (minimiert im Tray)"
LangString NAME_Ctx ${LANG_ENGLISH} "Explorer context menu 'Paneldeck'"
LangString NAME_Ctx ${LANG_GERMAN} "Explorer-Kontextmenü „Paneldeck“"
; Einträge der Gruppe „Paneldeck ▸“ (#525) – wie ctxmenu::ENTRIES (terminal, claude); Paneldeck schreibt sie beim
; ersten Start in der gespeicherten Sprache neu.
LangString STR_CtxOpen ${LANG_ENGLISH} "Open terminal here"
LangString STR_CtxOpen ${LANG_GERMAN} "Terminal hier öffnen"
LangString STR_CtxClaude ${LANG_ENGLISH} "Start Claude here"
LangString STR_CtxClaude ${LANG_GERMAN} "Claude hier starten"
LangString STR_Uninst ${LANG_ENGLISH} "Uninstall Paneldeck"
LangString STR_Uninst ${LANG_GERMAN} "Paneldeck deinstallieren"
LangString NAME_Pack ${LANG_ENGLISH} "Language pack (language servers, formatters, linters)"
LangString NAME_Pack ${LANG_GERMAN} "Sprachpaket (Sprachserver, Formatierer, Linter)"
LangString DESC_Pack ${LANG_ENGLISH} "Language servers, formatters and linters for Smart mode in the editor (incl. Node.js and PHP), in the folder langpack. Can also be added later with this installer."
LangString DESC_Pack ${LANG_GERMAN} "Sprachserver, Formatierer und Linter für den Smart-Modus des Editors (samt Node.js und PHP), im Ordner langpack. Lässt sich auch später mit diesem Installer nachinstallieren."
LangString STR_PackLicTitle ${LANG_ENGLISH} "Language pack licenses"
LangString STR_PackLicTitle ${LANG_GERMAN} "Lizenzen des Sprachpakets"
LangString STR_PackLicSub ${LANG_ENGLISH} "The tools of the language pack are separate programs under their own licenses."
LangString STR_PackLicSub ${LANG_GERMAN} "Die Werkzeuge des Sprachpakets sind eigene Programme unter ihren eigenen Lizenzen."
LangString STR_PackBusy ${LANG_ENGLISH} "The language pack is in use (is Paneldeck running with Smart mode?). The previous language pack was kept unchanged. Quit Paneldeck and run this installer again to update the language pack."
LangString STR_PackBusy ${LANG_GERMAN} "Das Sprachpaket wird gerade benutzt (läuft Paneldeck mit Smart-Modus?). Das bisherige Sprachpaket bleibt unverändert. Paneldeck beenden und diesen Installer erneut starten, um das Sprachpaket zu aktualisieren."
LangString STR_PackFail ${LANG_ENGLISH} "The language pack could not be written completely (disk full?). The previous language pack was kept unchanged."
LangString STR_PackFail ${LANG_GERMAN} "Das Sprachpaket ließ sich nicht vollständig schreiben (Datenträger voll?). Das bisherige Sprachpaket bleibt unverändert."
LangString NAME_Llama ${LANG_ENGLISH} "llama.cpp (local models, CPU and Vulkan)"
LangString NAME_Llama ${LANG_GERMAN} "llama.cpp (lokale Modelle, CPU und Vulkan)"
LangString DESC_Llama ${LANG_ENGLISH} "llama-server (CPU and Vulkan build) for chats with local GGUF models, which Paneldeck starts itself; in the folder llamacpp. Models are not included. CUDA (NVIDIA): the CUDA pack (Settings or the full installer) or an own build in llamacpp\cuda12 / llamacpp\cuda13."
LangString DESC_Llama ${LANG_GERMAN} "llama-server (CPU- und Vulkan-Build) für Chats mit lokalen GGUF-Modellen, das Paneldeck selbst startet; im Ordner llamacpp. Modelle sind nicht enthalten. CUDA (NVIDIA): das CUDA-Paket (Einstellungen oder Full-Installer) oder ein eigener Build in llamacpp\cuda12 / llamacpp\cuda13."
LangString NAME_CudaPack ${LANG_ENGLISH} "CUDA pack for NVIDIA graphics cards (download, about 750 MB)"
LangString NAME_CudaPack ${LANG_GERMAN} "CUDA-Paket für NVIDIA-Grafikkarten (Download, etwa 750 MB)"
LangString DESC_CudaPack ${LANG_ENGLISH} "Paneldeck downloads the CUDA pack of this version from its GitHub release on the next start and checks it against SHA256SUMS.txt: the CUDA build of llama-server and only the CUDA runtime DLLs (cudart, cublas, cublasLt; NVIDIA CUDA EULA). Too big for this installer. Needs a current NVIDIA driver, no admin rights. Also available later: Settings - Models - Servers and models."
LangString DESC_CudaPack ${LANG_GERMAN} "Paneldeck lädt beim nächsten Start das CUDA-Paket dieser Version aus ihrem GitHub-Release und prüft es gegen SHA256SUMS.txt: den CUDA-Build von llama-server und nur die CUDA-Laufzeit-DLLs (cudart, cublas, cublasLt; NVIDIA-CUDA-EULA). Zu groß für diesen Installer. Braucht einen aktuellen NVIDIA-Treiber, keine Admin-Rechte. Auch später möglich: Einstellungen - Modelle - Server und Modelle."
LangString STR_LlamaLicTitle ${LANG_ENGLISH} "llama.cpp licenses"
LangString STR_LlamaLicTitle ${LANG_GERMAN} "Lizenzen von llama.cpp"
LangString STR_LlamaLicSub ${LANG_ENGLISH} "llama.cpp is a separate program under its own licenses."
LangString STR_LlamaLicSub ${LANG_GERMAN} "llama.cpp ist ein eigenes Programm unter eigenen Lizenzen."
LangString STR_LlamaBusy ${LANG_ENGLISH} "llama.cpp is in use (is a llama-server running?). The previous llama.cpp was kept unchanged. Quit Paneldeck (and llama-server) and run this installer again to update llama.cpp."
LangString STR_LlamaBusy ${LANG_GERMAN} "llama.cpp wird gerade benutzt (läuft ein llama-server?). Das bisherige llama.cpp bleibt unverändert. Paneldeck (und llama-server) beenden und diesen Installer erneut starten, um llama.cpp zu aktualisieren."
LangString STR_LlamaFail ${LANG_ENGLISH} "llama.cpp could not be written completely (disk full?). The previous llama.cpp was kept unchanged."
LangString STR_LlamaFail ${LANG_GERMAN} "llama.cpp ließ sich nicht vollständig schreiben (Datenträger voll?). Das bisherige llama.cpp bleibt unverändert."
LangString NAME_Sd ${LANG_ENGLISH} "stable-diffusion.cpp (image generation, CPU and Vulkan)"
LangString NAME_Sd ${LANG_GERMAN} "stable-diffusion.cpp (Bilderzeugung, CPU und Vulkan)"
LangString DESC_Sd ${LANG_ENGLISH} "sd-server and sd-cli (CPU and Vulkan build) for generating images with local models in Local AI - Images, which Paneldeck starts itself; in the folder sdcpp. Models are not included and nothing is downloaded. CUDA (NVIDIA): the button Install CUDA for images in Paneldeck loads the CUDA pack for images on a click."
LangString DESC_Sd ${LANG_GERMAN} "sd-server und sd-cli (CPU- und Vulkan-Build) für die Bilderzeugung mit lokalen Modellen in Local AI - Bilder, die Paneldeck selbst startet; im Ordner sdcpp. Modelle sind nicht enthalten, nichts wird heruntergeladen. CUDA (NVIDIA): der Knopf CUDA für Bilder installieren in Paneldeck lädt das CUDA-Paket für Bilder auf Klick."
LangString STR_SdLicTitle ${LANG_ENGLISH} "stable-diffusion.cpp licenses"
LangString STR_SdLicTitle ${LANG_GERMAN} "Lizenzen von stable-diffusion.cpp"
LangString STR_SdLicSub ${LANG_ENGLISH} "stable-diffusion.cpp is a separate program under its own licenses."
LangString STR_SdLicSub ${LANG_GERMAN} "stable-diffusion.cpp ist ein eigenes Programm unter eigenen Lizenzen."
LangString STR_SdBusy ${LANG_ENGLISH} "stable-diffusion.cpp is in use (is an sd-server or sd-cli running?). The previous stable-diffusion.cpp was kept unchanged. Quit Paneldeck (and sd-server) and run this installer again to update stable-diffusion.cpp."
LangString STR_SdBusy ${LANG_GERMAN} "stable-diffusion.cpp wird gerade benutzt (läuft ein sd-server oder sd-cli?). Das bisherige stable-diffusion.cpp bleibt unverändert. Paneldeck (und sd-server) beenden und diesen Installer erneut starten, um stable-diffusion.cpp zu aktualisieren."
LangString STR_SdFail ${LANG_ENGLISH} "stable-diffusion.cpp could not be written completely (disk full?). The previous stable-diffusion.cpp was kept unchanged."
LangString STR_SdFail ${LANG_GERMAN} "stable-diffusion.cpp ließ sich nicht vollständig schreiben (Datenträger voll?). Das bisherige stable-diffusion.cpp bleibt unverändert."

LangString STR_BackupFail ${LANG_ENGLISH} "Your Paneldeck data (paneldeck-data) could not be backed up before the update (disk full or no access?). Setup was cancelled and nothing was changed."
LangString STR_BackupFail ${LANG_GERMAN} "Deine Paneldeck-Daten (paneldeck-data) konnten vor dem Update nicht gesichert werden (Datenträger voll oder kein Zugriff?). Das Setup wurde abgebrochen, nichts wurde geändert."

; Daten an anderen Orten, Übersicht, Übernahme, Deinstallation (#472)
LangString STR_FindTitle ${LANG_ENGLISH} "Paneldeck data found"
LangString STR_FindTitle ${LANG_GERMAN} "Paneldeck-Daten gefunden"
LangString STR_FindSub ${LANG_ENGLISH} "Take over data from another place? It is copied – the original stays."
LangString STR_FindSub ${LANG_GERMAN} "Daten von einem anderen Ort übernehmen? Sie werden kopiert – das Original bleibt."
LangString STR_FindIntro ${LANG_ENGLISH} "Setup found Paneldeck data in these places. Choose one to copy into the data folder of this installation, or do not take over anything."
LangString STR_FindIntro ${LANG_GERMAN} "Das Setup hat an diesen Orten Paneldeck-Daten gefunden. Wähle einen, um ihn in den Datenordner dieser Installation zu kopieren, oder übernimm nichts."
LangString STR_FindVersion ${LANG_ENGLISH} "Version"
LangString STR_FindVersion ${LANG_GERMAN} "Version"
LangString STR_FindChanged ${LANG_ENGLISH} "last change"
LangString STR_FindChanged ${LANG_GERMAN} "zuletzt geändert"
LangString STR_FindNone ${LANG_ENGLISH} "Do not take over"
LangString STR_FindNone ${LANG_GERMAN} "Nicht übernehmen"
LangString STR_FindTargetHas ${LANG_ENGLISH} "The target data folder already contains data:"
LangString STR_FindTargetHas ${LANG_GERMAN} "Der Ziel-Datenordner enthält schon Daten:"
LangString STR_FindReplace ${LANG_ENGLISH} "Replace target (backed up first)"
LangString STR_FindReplace ${LANG_GERMAN} "Ziel ersetzen (wird vorher gesichert)"
LangString STR_FindNeedReplace ${LANG_ENGLISH} "The target data folder already contains data. Tick “Replace target (backed up first)” to take over the chosen data, or choose “Do not take over”."
LangString STR_FindNeedReplace ${LANG_GERMAN} "Der Ziel-Datenordner enthält schon Daten. Hake „Ziel ersetzen (wird vorher gesichert)“ an, um die gewählten Daten zu übernehmen, oder wähle „Nicht übernehmen“."
LangString STR_OvTitle ${LANG_ENGLISH} "Overview"
LangString STR_OvTitle ${LANG_GERMAN} "Übersicht"
LangString STR_OvSub ${LANG_ENGLISH} "This is what Setup will do. Click Install to start."
LangString STR_OvSub ${LANG_GERMAN} "Das wird das Setup tun. Mit Installieren geht es los."
LangString STR_OvNew ${LANG_ENGLISH} "New installation of Paneldeck"
LangString STR_OvNew ${LANG_GERMAN} "Neuinstallation von Paneldeck"
LangString STR_OvUpdate ${LANG_ENGLISH} "Update from"
LangString STR_OvUpdate ${LANG_GERMAN} "Update von"
LangString STR_OvDowngrade ${LANG_ENGLISH} "Downgrade from"
LangString STR_OvDowngrade ${LANG_GERMAN} "Downgrade von"
LangString STR_OvTo ${LANG_ENGLISH} "to"
LangString STR_OvTo ${LANG_GERMAN} "auf"
LangString STR_OvReinstall ${LANG_ENGLISH} "Reinstall Paneldeck"
LangString STR_OvReinstall ${LANG_GERMAN} "Paneldeck erneut installieren:"
LangString STR_OvDowngradeWarn ${LANG_ENGLISH} "Warning: this is an older version. It may not read data saved by the newer one – your data is backed up first."
LangString STR_OvDowngradeWarn ${LANG_GERMAN} "Achtung: Das ist eine ältere Version. Sie kann Daten der neueren eventuell nicht lesen – deine Daten werden vorher gesichert."
LangString STR_OvTarget ${LANG_ENGLISH} "Program folder:"
LangString STR_OvTarget ${LANG_GERMAN} "Programmordner:"
LangString STR_OvData ${LANG_ENGLISH} "Data folder:"
LangString STR_OvData ${LANG_GERMAN} "Datenordner:"
LangString STR_OvDataNew ${LANG_ENGLISH} "new, empty"
LangString STR_OvDataNew ${LANG_GERMAN} "neu, leer"
LangString STR_OvTake ${LANG_ENGLISH} "Data folder gets a copy of:"
LangString STR_OvTake ${LANG_GERMAN} "Datenordner bekommt eine Kopie von:"
LangString STR_OvBackup ${LANG_ENGLISH} "Backup to:"
LangString STR_OvBackup ${LANG_GERMAN} "Sicherung nach:"
LangString STR_OvNoBackup ${LANG_ENGLISH} "Backup: not needed (no data yet)"
LangString STR_OvNoBackup ${LANG_GERMAN} "Sicherung: nicht nötig (noch keine Daten)"
LangString STR_OvComps ${LANG_ENGLISH} "Components:"
LangString STR_OvComps ${LANG_GERMAN} "Komponenten:"
LangString STR_StNew ${LANG_ENGLISH} "new"
LangString STR_StNew ${LANG_GERMAN} "neu"
LangString STR_StUpd ${LANG_ENGLISH} "updated"
LangString STR_StUpd ${LANG_GERMAN} "aktualisiert"
LangString STR_StKept ${LANG_ENGLISH} "kept as it is"
LangString STR_StKept ${LANG_GERMAN} "bleibt, wie es ist"
LangString STR_OvBack ${LANG_ENGLISH} "To change anything, click Back."
LangString STR_OvBack ${LANG_GERMAN} "Ändern über Zurück."
LangString STR_TakeFail ${LANG_ENGLISH} "The data could not be copied (disk full or no access?). The data folder was left unchanged; the installation goes on."
LangString STR_TakeFail ${LANG_GERMAN} "Die Daten konnten nicht kopiert werden (Datenträger voll oder kein Zugriff?). Der Datenordner bleibt unverändert; die Installation geht weiter."
LangString STR_TakeBusy ${LANG_ENGLISH} "The data folder is in use (is Paneldeck running?). It was left unchanged; the installation goes on. Quit Paneldeck and run Setup again to take over the data."
LangString STR_TakeBusy ${LANG_GERMAN} "Der Datenordner wird gerade benutzt (läuft Paneldeck?). Er bleibt unverändert; die Installation geht weiter. Paneldeck beenden und das Setup erneut starten, um die Daten zu übernehmen."
LangString STR_TakeRestored ${LANG_ENGLISH} "An earlier takeover was interrupted. Its previous data folder (paneldeck-data.replaced) was put back as paneldeck-data, and nothing was taken over this time; the installation goes on. Run Setup again to take over the data."
LangString STR_TakeRestored ${LANG_GERMAN} "Eine frühere Übernahme wurde unterbrochen. Ihr bisheriger Datenordner (paneldeck-data.replaced) wurde als paneldeck-data zurückgeholt, diesmal wurde nichts übernommen; die Installation geht weiter. Das Setup erneut starten, um die Daten zu übernehmen."
LangString STR_TakeLeftover ${LANG_ENGLISH} "An earlier takeover left the folder below, which holds older data. Nothing was taken over and nothing was deleted; the installation goes on. Check the folder, move or delete it, then run Setup again to take over the data."
LangString STR_TakeLeftover ${LANG_GERMAN} "Eine frühere Übernahme hat den Ordner unten mit älteren Daten hinterlassen. Es wurde nichts übernommen und nichts gelöscht; die Installation geht weiter. Den Ordner prüfen, verschieben oder löschen, dann das Setup erneut starten, um die Daten zu übernehmen."
LangString STR_TakeRollback ${LANG_ENGLISH} "The data could not be taken over, and the previous data folder could not be put back. It is in the folder below – quit Paneldeck and rename it to paneldeck-data. It is also in the backup before the update in %LOCALAPPDATA%\Paneldeck-Backups."
LangString STR_TakeRollback ${LANG_GERMAN} "Die Daten konnten nicht übernommen werden, und der bisherige Datenordner ließ sich nicht zurückholen. Er liegt im Ordner unten – Paneldeck beenden und ihn in paneldeck-data umbenennen. Er steckt außerdem in der Sicherung vor dem Update in %LOCALAPPDATA%\Paneldeck-Backups."
LangString STR_TakeKept ${LANG_ENGLISH} "The data was taken over. The profiles or backups of the previous data folder could not be moved into the new one, so the previous data folder was kept in the folder below. Move profiles and backups from there yourself if you need them."
LangString STR_TakeKept ${LANG_GERMAN} "Die Daten wurden übernommen. Profile oder Sicherungen des bisherigen Datenordners ließen sich nicht in den neuen verschieben, darum bleibt der bisherige Datenordner im Ordner unten liegen. Bei Bedarf profiles und backups von dort selbst verschieben."
LangString NAME_UnMain ${LANG_ENGLISH} "Paneldeck (program files, shortcuts, registry entries)"
LangString NAME_UnMain ${LANG_GERMAN} "Paneldeck (Programmdateien, Verknüpfungen, Registry-Einträge)"
LangString NAME_UnData ${LANG_ENGLISH} "Delete data (paneldeck-data, backed up first)"
LangString NAME_UnData ${LANG_GERMAN} "Daten löschen (paneldeck-data, wird vorher gesichert)"
LangString DESC_UnMain ${LANG_ENGLISH} "Removes Paneldeck. Your data (settings, sessions, history) is kept."
LangString DESC_UnMain ${LANG_GERMAN} "Entfernt Paneldeck. Deine Daten (Einstellungen, Sitzungen, Verläufe) bleiben."
LangString DESC_UnData ${LANG_ENGLISH} "Also deletes the data folder paneldeck-data. It is copied to %LOCALAPPDATA%\Paneldeck-Backups first; if that fails, or while Paneldeck is running, the data is kept."
LangString DESC_UnData ${LANG_GERMAN} "Löscht auch den Datenordner paneldeck-data. Er wird vorher nach %LOCALAPPDATA%\Paneldeck-Backups kopiert; scheitert das oder läuft Paneldeck noch, bleiben die Daten."
LangString STR_UnBackupFail ${LANG_ENGLISH} "Your data (paneldeck-data) could not be backed up (disk full or no access?), so it was NOT deleted."
LangString STR_UnBackupFail ${LANG_GERMAN} "Deine Daten (paneldeck-data) konnten nicht gesichert werden (Datenträger voll oder kein Zugriff?) und wurden deshalb NICHT gelöscht."
LangString STR_UnDataBusy ${LANG_ENGLISH} "Paneldeck is still running on this data folder (or one of its profiles), so your data (paneldeck-data) was neither backed up nor deleted. Quit Paneldeck and delete the folder yourself if you no longer need it."
LangString STR_UnDataBusy ${LANG_GERMAN} "Paneldeck läuft noch mit diesem Datenordner (oder einem Profil darin), darum wurden deine Daten (paneldeck-data) weder gesichert noch gelöscht. Paneldeck beenden und den Ordner selbst löschen, wenn du ihn nicht mehr brauchst."

; Sicherung des Datenordners vor dem Überinstallieren (3.5.1) bzw. vor „Daten löschen“ (#472)
!include "backup-data.nsh"

Function un.onInit
  !insertmacro MUI_UNGETLANGUAGE
FunctionEnd

Section "$(NAME_Main)" SecMain
  SectionIn RO
  ; Vor jeder Änderung: vorhandenen Datenordner nach %LOCALAPPDATA%\Paneldeck-Backups kopieren; scheitert das, endet das
  ; Setup hier (Exit-Code 2), ohne etwas zu ändern.
  Call BackupDataDir
  ; #472: auf der Seite „Daten gefunden“ gewählten Datenordner kopieren (nie im stillen Modus)
  Call PdApplyTakeover
  SetOutPath "$INSTDIR"
  ; Läuft Paneldeck gerade (Update), sind die Dateien gesperrt – umbenennen darf Windows aber (InstallBusyFile). Die laufende
  ; Instanz bleibt unberührt, die neuen Dateien liegen sofort am Platz. Reihenfolge: erst die ConPTY, dann paneldeck.exe –
  ; bricht die .exe ab, läuft die bisherige mit der neuen ConPTY (verträglich); nie eine neue .exe ohne ihre ConPTY.
  !insertmacro InstallBusyFile "${CONPTY_DIR}\conpty.dll" "conpty.dll"
  !insertmacro InstallBusyFile "${CONPTY_DIR}\OpenConsole.exe" "OpenConsole.exe"
!ifdef LS_EXE
  ; paneldeck-ls läuft ggf. als Sprachserver: wie die übrigen Programmdateien per Umbenennen ersetzen
  !insertmacro InstallBusyFile "${LS_EXE}" "paneldeck-ls.exe"
!endif
!ifdef PDFIUM_DIR
  ; PDF-Engine (#523): vor der .exe – die neue .exe lädt nur die Bibliothek, deren SHA-256 zu ihrem Pin passt; die bisherige
  ; .exe meldet mit der neuen Bibliothek nur „PDFium fehlt“, bis sie ersetzt ist.
  !insertmacro InstallBusyFile "${PDFIUM_DIR}\pdfium.dll" "pdfium.dll"
!endif
!ifdef SHELL_DIR
  ; Die DLL kann im COM-Surrogat (dllhost.exe) geladen sein: umbenennen statt überschreiben
  !insertmacro InstallBusyFile "${SHELL_DIR}\paneldeck_shell.dll" "paneldeck_shell.dll"
  File "${SHELL_DIR}\paneldeck-shell.msix"
!endif
  !insertmacro InstallBusyFile "${EXE}" "paneldeck.exe"
  File "..\README.md"
  File "..\README.de.md"
  File "..\Changelog.md"
  File "..\Changelog.de.md"
  File "..\THIRD_PARTY.md"
  File "..\THIRD_PARTY_LICENSES.txt"
  File "..\LICENSE"
  SetOutPath "$INSTDIR\licenses"
  File "..\assets\fonts\LICENSE-Cascadia.txt"
  File "..\assets\fonts\LICENSE-NotoColorEmoji.txt"
  File "..\assets\fonts\LICENSE-Lucide.txt"
  File "/oname=LICENSE-ConPTY.txt" "..\tools\license-extra\conpty-MIT.txt"
  File "/oname=NOTICE-ConPTY.md" "..\tools\license-extra\conpty-NOTICE.md"
!ifdef PDFIUM_DIR
  File "${PDFIUM_DIR}\LICENSE-PDFium.txt"
!endif
  SetOutPath "$INSTDIR"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  CreateDirectory "$SMPROGRAMS\Paneldeck"
  CreateShortcut "$SMPROGRAMS\Paneldeck\Paneldeck.lnk" "$INSTDIR\paneldeck.exe"
  CreateShortcut "$SMPROGRAMS\Paneldeck\$(STR_Uninst).lnk" "$INSTDIR\Uninstall.exe"

  WriteRegStr HKCU "Software\Paneldeck" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Paneldeck" "DisplayName" "Paneldeck"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Paneldeck" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Paneldeck" "Publisher" "Paneldeck"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Paneldeck" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Paneldeck" "DisplayIcon" "$INSTDIR\paneldeck.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Paneldeck" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Paneldeck" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Paneldeck" "NoRepair" 1
SectionEnd

!ifdef LANGPACK
; Sprachpaket (#368): nur im Full-Installer (-DLANGPACK -DFULL), dort standardmäßig angehakt (abwählbar); NSIS zeigt die Größe.
; Der Lite-Installer (ohne -DLANGPACK) fasst einen vorhandenen Ordner langpack\ bei einem Update nie an (nur die Deinstallation räumt ihn weg).
Section "$(NAME_Pack)" SecPack
  ; Altes Paket ganz ersetzen (Werkzeuge können wegfallen); eigene Pfade je Werkzeug stehen in den Einstellungen.
  ; Nie ein halbes Paket (G9): erst vollständig nach langpack.new auspacken, dann tauschen (langpack -> langpack.old,
  ; langpack.new -> langpack). Läuft Paneldeck mit Smart-Modus, halten Sprachserver Dateien im alten Ordner offen und
  ; Windows verweigert das Umbenennen: dann bleibt das bisherige Paket unverändert, und eine Meldung sagt, was zu tun ist.
  SetOutPath "$INSTDIR"
  RMDir /r "$INSTDIR\langpack.new"
  RMDir /r "$INSTDIR\langpack.old"
  ClearErrors
  SetOutPath "$INSTDIR\langpack.new"
  File /r "${LANGPACK}\*.*"
  SetOutPath "$INSTDIR"
  ${If} ${Errors}
    RMDir /r "$INSTDIR\langpack.new"
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_PackFail)" /SD IDOK
    Goto pack_done
  ${EndIf}
  ${If} ${FileExists} "$INSTDIR\langpack\*.*"
    ClearErrors
    Rename "$INSTDIR\langpack" "$INSTDIR\langpack.old"
    ${If} ${Errors}
      RMDir /r "$INSTDIR\langpack.new"
      MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_PackBusy)" /SD IDOK
      Goto pack_done
    ${EndIf}
  ${EndIf}
  ClearErrors
  Rename "$INSTDIR\langpack.new" "$INSTDIR\langpack"
  ${If} ${Errors}
    ; sehr unwahrscheinlich (gerade selbst angelegt): bisherigen Stand zurück
    Rename "$INSTDIR\langpack.old" "$INSTDIR\langpack"
    RMDir /r "$INSTDIR\langpack.new"
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_PackFail)" /SD IDOK
    Goto pack_done
  ${EndIf}
  RMDir /r /REBOOTOK "$INSTDIR\langpack.old"
  pack_done:
  SetOutPath "$INSTDIR"
SectionEnd

Function PackLicensePre
  ${IfNot} ${SectionIsSelected} ${SecPack}
    Abort
  ${EndIf}
FunctionEnd
!endif

!ifdef LLAMACPP
; llama.cpp (#404): in Lite und Full (-DLLAMACPP); Lite: standardmäßig nicht angehakt, Full (-DFULL): angehakt (abwählbar); NSIS zeigt
; die Größe der Komponente. Die Builds werden ganz ersetzt; die CUDA-Ordner (vom Nutzer gefüllt) bleiben unberührt.
!ifdef FULL
Section "$(NAME_Llama)" SecLlama
!else
Section /o "$(NAME_Llama)" SecLlama
!endif
  ; W3: Läuft noch ein llama-server aus der Komponente (Paneldeck beendet seine eigenen vorher; einen von Hand gestarteten
  ; nicht), sind seine Dateien gesperrt: bis zu 10 s warten. Bleibt er, wird die Komponente nicht angefasst – lieber der alte
  ; Build als ein gemischter Stand aus alten und neuen Dateien.
  StrCpy $R9 0
llama_busy_check:
  StrCpy $R8 ""
  ${If} ${FileExists} "$INSTDIR\llamacpp\cpu\llama-server.exe"
    ClearErrors
    FileOpen $R7 "$INSTDIR\llamacpp\cpu\llama-server.exe" a
    ${If} ${Errors}
      StrCpy $R8 "busy"
    ${Else}
      FileClose $R7
    ${EndIf}
  ${EndIf}
  ${If} ${FileExists} "$INSTDIR\llamacpp\vulkan\llama-server.exe"
    ClearErrors
    FileOpen $R7 "$INSTDIR\llamacpp\vulkan\llama-server.exe" a
    ${If} ${Errors}
      StrCpy $R8 "busy"
    ${Else}
      FileClose $R7
    ${EndIf}
  ${EndIf}
  ${If} $R8 == "busy"
    IntOp $R9 $R9 + 1
    ${If} $R9 < 20
      Sleep 500
      Goto llama_busy_check
    ${EndIf}
    DetailPrint "llama.cpp: llama-server is running – component left unchanged"
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_LlamaBusy)" /SD IDOK
    Goto llama_done
  ${EndIf}
  ; G14: nie ein halber Build. Erst alles nach cpu.new\, vulkan.new\ (und *.new-Dateien) auspacken; klappt das nicht (Datenträger
  ; voll; im stillen Modus bricht NSIS bei Schreibfehlern nicht ab), bleibt der bisherige Stand und eine Meldung sagt es. Dann je
  ; Ordner tauschen (X -> X.old, X.new -> X), bei einem Fehler alles zurück. Die CUDA-Ordner werden nie angefasst. Reste eines
  ; Abbruchs räumt Paneldeck beim Start weg (app/update/llama.rs, recover).
  SetOutPath "$INSTDIR"
  RMDir /r "$INSTDIR\llamacpp\cpu.new"
  RMDir /r "$INSTDIR\llamacpp\vulkan.new"
  RMDir /r "$INSTDIR\llamacpp\cpu.old"
  RMDir /r "$INSTDIR\llamacpp\vulkan.old"
  Delete "$INSTDIR\llamacpp\llamacpp.json.new"
  Delete "$INSTDIR\llamacpp\LICENSES.txt.new"
  ClearErrors
  SetOutPath "$INSTDIR\llamacpp\cpu.new"
  File /r "${LLAMACPP}\cpu\*.*"
  SetOutPath "$INSTDIR\llamacpp\vulkan.new"
  File /r "${LLAMACPP}\vulkan\*.*"
  SetOutPath "$INSTDIR\llamacpp"
  File "/oname=llamacpp.json.new" "${LLAMACPP}\llamacpp.json"
  File "/oname=LICENSES.txt.new" "${LLAMACPP}\LICENSES.txt"
  SetOutPath "$INSTDIR"
  ${If} ${Errors}
    Call LlamaDropNew
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_LlamaFail)" /SD IDOK
    Goto llama_done
  ${EndIf}
  ; Inhalts-Hash des zuletzt von Paneldeck selbst installierten Stands („llama.cpp installieren“): gilt nach diesem Ersetzen nicht mehr
  Delete "$INSTDIR\llamacpp\.content-sha256"
  ; cpu
  ${If} ${FileExists} "$INSTDIR\llamacpp\cpu\*.*"
    ClearErrors
    Rename "$INSTDIR\llamacpp\cpu" "$INSTDIR\llamacpp\cpu.old"
    ${If} ${Errors}
      Call LlamaDropNew
      MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_LlamaBusy)" /SD IDOK
      Goto llama_done
    ${EndIf}
  ${EndIf}
  ClearErrors
  Rename "$INSTDIR\llamacpp\cpu.new" "$INSTDIR\llamacpp\cpu"
  ${If} ${Errors}
    Rename "$INSTDIR\llamacpp\cpu.old" "$INSTDIR\llamacpp\cpu"
    Call LlamaDropNew
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_LlamaFail)" /SD IDOK
    Goto llama_done
  ${EndIf}
  ; vulkan (scheitert es, kommt auch cpu zurück: beide Builds bleiben vom selben Stand)
  ${If} ${FileExists} "$INSTDIR\llamacpp\vulkan\*.*"
    ClearErrors
    Rename "$INSTDIR\llamacpp\vulkan" "$INSTDIR\llamacpp\vulkan.old"
    ${If} ${Errors}
      Call LlamaUndoCpu
      Call LlamaDropNew
      MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_LlamaBusy)" /SD IDOK
      Goto llama_done
    ${EndIf}
  ${EndIf}
  ClearErrors
  Rename "$INSTDIR\llamacpp\vulkan.new" "$INSTDIR\llamacpp\vulkan"
  ${If} ${Errors}
    Rename "$INSTDIR\llamacpp\vulkan.old" "$INSTDIR\llamacpp\vulkan"
    Call LlamaUndoCpu
    Call LlamaDropNew
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_LlamaFail)" /SD IDOK
    Goto llama_done
  ${EndIf}
  ; Beschreibung und Lizenzen (kleine Dateien, gerade selbst geschrieben)
  Delete "$INSTDIR\llamacpp\llamacpp.json"
  Rename "$INSTDIR\llamacpp\llamacpp.json.new" "$INSTDIR\llamacpp\llamacpp.json"
  Delete "$INSTDIR\llamacpp\LICENSES.txt"
  Rename "$INSTDIR\llamacpp\LICENSES.txt.new" "$INSTDIR\llamacpp\LICENSES.txt"
  RMDir /r /REBOOTOK "$INSTDIR\llamacpp\cpu.old"
  RMDir /r /REBOOTOK "$INSTDIR\llamacpp\vulkan.old"
  CreateDirectory "$INSTDIR\llamacpp\cuda12"
  CreateDirectory "$INSTDIR\llamacpp\cuda13"
llama_done:
  SetOutPath "$INSTDIR"
SectionEnd

; Ausgepackte, nicht getauschte Teile verwerfen (G14).
Function LlamaDropNew
  RMDir /r "$INSTDIR\llamacpp\cpu.new"
  RMDir /r "$INSTDIR\llamacpp\vulkan.new"
  Delete "$INSTDIR\llamacpp\llamacpp.json.new"
  Delete "$INSTDIR\llamacpp\LICENSES.txt.new"
FunctionEnd

; cpu ist schon getauscht, vulkan nicht: den bisherigen cpu-Build zurückholen (G14).
Function LlamaUndoCpu
  ${If} ${FileExists} "$INSTDIR\llamacpp\cpu.old\*.*"
    ClearErrors
    Rename "$INSTDIR\llamacpp\cpu" "$INSTDIR\llamacpp\cpu.new"
    ${IfNot} ${Errors}
      Rename "$INSTDIR\llamacpp\cpu.old" "$INSTDIR\llamacpp\cpu"
    ${EndIf}
  ${EndIf}
FunctionEnd

Function LlamaLicensePre
  ${IfNot} ${SectionIsSelected} ${SecLlama}
    Abort
  ${EndIf}
FunctionEnd

!ifdef FULL
; CUDA-Paket (#482): zu groß für den Full-Installer (NSIS: über 2 GiB Daten, tools/cudapack.py plan) und NSIS lädt nichts über
; HTTPS. Die Komponente (standardmäßig NICHT angehakt) legt nur die Anforderung cuda-pack.request ab; Paneldeck lädt das Paket
; beim nächsten Start aus dem Release dieser Version und prüft es gegen SHA256SUMS.txt (app/update/cuda_pack.rs).
Section /o "$(NAME_CudaPack)" SecCudaPack
  ${IfNot} ${FileExists} "$INSTDIR\cuda\cuda-pack.json"
    ClearErrors
    FileOpen $0 "$INSTDIR\cuda-pack.request" w
    ${IfNot} ${Errors}
      FileWrite $0 "${VERSION}"
      FileClose $0
    ${EndIf}
  ${EndIf}
SectionEnd
!endif
!endif

!ifdef SDCPP
; stable-diffusion.cpp (#483): nur im Full-Installer, angehakt (abwählbar, wie llama.cpp im Full-Installer); NSIS zeigt die Größe.
; Aufbau wie llama.cpp: die Builds cpu\ und vulkan\ werden ganz ersetzt (erst *.new auspacken, dann tauschen, bei einem Fehler
; zurück), die CUDA-Ordner (vom Nutzer gefüllt) bleiben unberührt. Der Lite-Installer hat die Komponente nicht und fasst sdcpp\
; nie an (nur die Deinstallation räumt es weg).
Section "$(NAME_Sd)" SecSd
  ; Läuft noch ein sd-server/sd-cli aus der Komponente (Paneldeck beendet seine eigenen beim Beenden), sind seine Dateien
  ; gesperrt: bis zu 10 s warten. Bleibt es, wird die Komponente nicht angefasst.
  StrCpy $R9 0
sd_busy_check:
  StrCpy $R8 ""
  !insertmacro SdBusyFile "cpu\sd-server.exe"
  !insertmacro SdBusyFile "cpu\sd-cli.exe"
  !insertmacro SdBusyFile "vulkan\sd-server.exe"
  !insertmacro SdBusyFile "vulkan\sd-cli.exe"
  ${If} $R8 == "busy"
    IntOp $R9 $R9 + 1
    ${If} $R9 < 20
      Sleep 500
      Goto sd_busy_check
    ${EndIf}
    DetailPrint "stable-diffusion.cpp: sd-server/sd-cli is running – component left unchanged"
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_SdBusy)" /SD IDOK
    Goto sd_done
  ${EndIf}
  ; Nie ein halber Build (wie G14): erst alles nach cpu.new\, vulkan.new\ (und *.new-Dateien) auspacken, dann je Ordner tauschen.
  SetOutPath "$INSTDIR"
  RMDir /r "$INSTDIR\sdcpp\cpu.new"
  RMDir /r "$INSTDIR\sdcpp\vulkan.new"
  RMDir /r "$INSTDIR\sdcpp\cpu.old"
  RMDir /r "$INSTDIR\sdcpp\vulkan.old"
  Delete "$INSTDIR\sdcpp\sdcpp.json.new"
  Delete "$INSTDIR\sdcpp\LICENSES.txt.new"
  ClearErrors
  SetOutPath "$INSTDIR\sdcpp\cpu.new"
  File /r "${SDCPP}\cpu\*.*"
  SetOutPath "$INSTDIR\sdcpp\vulkan.new"
  File /r "${SDCPP}\vulkan\*.*"
  SetOutPath "$INSTDIR\sdcpp"
  File "/oname=sdcpp.json.new" "${SDCPP}\sdcpp.json"
  File "/oname=LICENSES.txt.new" "${SDCPP}\LICENSES.txt"
  SetOutPath "$INSTDIR"
  ${If} ${Errors}
    Call SdDropNew
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_SdFail)" /SD IDOK
    Goto sd_done
  ${EndIf}
  ; Marker eines früheren Stands (Full-ZIP) gilt nach diesem Ersetzen nicht mehr; der Installer legt keinen ab.
  Delete "$INSTDIR\sdcpp\.content-sha256"
  ; cpu
  ${If} ${FileExists} "$INSTDIR\sdcpp\cpu\*.*"
    ClearErrors
    Rename "$INSTDIR\sdcpp\cpu" "$INSTDIR\sdcpp\cpu.old"
    ${If} ${Errors}
      Call SdDropNew
      MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_SdBusy)" /SD IDOK
      Goto sd_done
    ${EndIf}
  ${EndIf}
  ClearErrors
  Rename "$INSTDIR\sdcpp\cpu.new" "$INSTDIR\sdcpp\cpu"
  ${If} ${Errors}
    Rename "$INSTDIR\sdcpp\cpu.old" "$INSTDIR\sdcpp\cpu"
    Call SdDropNew
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_SdFail)" /SD IDOK
    Goto sd_done
  ${EndIf}
  ; vulkan (scheitert es, kommt auch cpu zurück: beide Builds bleiben vom selben Stand)
  ${If} ${FileExists} "$INSTDIR\sdcpp\vulkan\*.*"
    ClearErrors
    Rename "$INSTDIR\sdcpp\vulkan" "$INSTDIR\sdcpp\vulkan.old"
    ${If} ${Errors}
      Call SdUndoCpu
      Call SdDropNew
      MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_SdBusy)" /SD IDOK
      Goto sd_done
    ${EndIf}
  ${EndIf}
  ClearErrors
  Rename "$INSTDIR\sdcpp\vulkan.new" "$INSTDIR\sdcpp\vulkan"
  ${If} ${Errors}
    Rename "$INSTDIR\sdcpp\vulkan.old" "$INSTDIR\sdcpp\vulkan"
    Call SdUndoCpu
    Call SdDropNew
    MessageBox MB_OK|MB_ICONEXCLAMATION "$(STR_SdFail)" /SD IDOK
    Goto sd_done
  ${EndIf}
  Delete "$INSTDIR\sdcpp\sdcpp.json"
  Rename "$INSTDIR\sdcpp\sdcpp.json.new" "$INSTDIR\sdcpp\sdcpp.json"
  Delete "$INSTDIR\sdcpp\LICENSES.txt"
  Rename "$INSTDIR\sdcpp\LICENSES.txt.new" "$INSTDIR\sdcpp\LICENSES.txt"
  RMDir /r /REBOOTOK "$INSTDIR\sdcpp\cpu.old"
  RMDir /r /REBOOTOK "$INSTDIR\sdcpp\vulkan.old"
  CreateDirectory "$INSTDIR\sdcpp\cuda12"
  CreateDirectory "$INSTDIR\sdcpp\cuda13"
sd_done:
  SetOutPath "$INSTDIR"
SectionEnd

Function SdDropNew
  RMDir /r "$INSTDIR\sdcpp\cpu.new"
  RMDir /r "$INSTDIR\sdcpp\vulkan.new"
  Delete "$INSTDIR\sdcpp\sdcpp.json.new"
  Delete "$INSTDIR\sdcpp\LICENSES.txt.new"
FunctionEnd

Function SdUndoCpu
  ${If} ${FileExists} "$INSTDIR\sdcpp\cpu.old\*.*"
    ClearErrors
    Rename "$INSTDIR\sdcpp\cpu" "$INSTDIR\sdcpp\cpu.new"
    ${IfNot} ${Errors}
      Rename "$INSTDIR\sdcpp\cpu.old" "$INSTDIR\sdcpp\cpu"
    ${EndIf}
  ${EndIf}
FunctionEnd

Function SdLicensePre
  ${IfNot} ${SectionIsSelected} ${SecSd}
    Abort
  ${EndIf}
FunctionEnd
!endif

Section "$(NAME_Desktop)" SecDesktop
  CreateShortcut "$DESKTOP\Paneldeck.lnk" "$INSTDIR\paneldeck.exe"
SectionEnd

Section /o "$(NAME_Auto)" SecAutostart
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Paneldeck" '"$INSTDIR\paneldeck.exe" --tray'
SectionEnd

; Kontextmenü (#525, seit 3.11.0): eine Gruppe „Paneldeck ▸“ (Aufbau wie ctxmenu::windows::plan). Ordner-Gruppe mit
; „Terminal hier öffnen“ und „Claude hier starten“ – wie bisher die beiden Einträge.
!macro PD_CTX_GROUP KEY PH
  WriteRegStr HKCU "${KEY}" "MUIVerb" "Paneldeck"
  WriteRegStr HKCU "${KEY}" "Icon" '"$INSTDIR\paneldeck.exe"'
  WriteRegStr HKCU "${KEY}" "SubCommands" ""
  WriteRegStr HKCU "${KEY}" "PaneldeckCommand" '"$INSTDIR\paneldeck.exe"'
  WriteRegStr HKCU "${KEY}" "PaneldeckLayout" "1"
  WriteRegStr HKCU "${KEY}\shell\01terminal" "MUIVerb" "$(STR_CtxOpen)"
  WriteRegStr HKCU "${KEY}\shell\01terminal\command" "" '"$INSTDIR\paneldeck.exe" --open "${PH}"'
  WriteRegStr HKCU "${KEY}\shell\02claude" "MUIVerb" "$(STR_CtxClaude)"
  WriteRegStr HKCU "${KEY}\shell\02claude\command" "" '"$INSTDIR\paneldeck.exe" --claude --open "${PH}"'
!macroend

; $0 = "1", wenn Paneldeck das Menü schon im neuen Aufbau verwaltet (Wert PaneldeckCommand an einer der Gruppen) – dann
; gelten die Einstellungen in Paneldeck und der Installer ändert nichts.
!macro PD_CTX_MANAGED
  StrCpy $0 "0"
  ClearErrors
  ReadRegStr $1 HKCU "Software\Classes\Directory\shell\Paneldeck" "PaneldeckCommand"
  ${IfNot} ${Errors}
    StrCpy $0 "1"
  ${EndIf}
  ClearErrors
  ReadRegStr $1 HKCU "Software\Classes\Directory\Background\shell\Paneldeck" "PaneldeckCommand"
  ${IfNot} ${Errors}
    StrCpy $0 "1"
  ${EndIf}
  ClearErrors
  ReadRegStr $1 HKCU "Software\Classes\*\shell\Paneldeck" "PaneldeckCommand"
  ${IfNot} ${Errors}
    StrCpy $0 "1"
  ${EndIf}
  ClearErrors
!macroend

Section "$(NAME_Ctx)" SecContext
  !insertmacro PD_CTX_MANAGED
  ${If} $0 != "1"
    ; Update von 3.10 und älter: flache Einträge ersetzen. Der Editor-Eintrag (*\shell\PaneldeckEdit) bleibt – Paneldeck
    ; übernimmt ihn beim ersten Start in die Gruppe („In Paneldeck öffnen“) und entfernt ihn dann.
    DeleteRegKey HKCU "Software\Classes\Directory\shell\Paneldeck"
    DeleteRegKey HKCU "Software\Classes\Directory\Background\shell\Paneldeck"
    DeleteRegKey HKCU "Software\Classes\Directory\shell\PaneldeckClaude"
    DeleteRegKey HKCU "Software\Classes\Directory\Background\shell\PaneldeckClaude"
    !insertmacro PD_CTX_GROUP "Software\Classes\Directory\shell\Paneldeck" "%1"
    !insertmacro PD_CTX_GROUP "Software\Classes\Directory\Background\shell\Paneldeck" "%V"
  ${EndIf}
SectionEnd

LangString DESC_Main ${LANG_GERMAN} "Das Programm selbst."
LangString DESC_Main ${LANG_ENGLISH} "The program itself."
LangString DESC_Desktop ${LANG_GERMAN} "Verknüpfung auf dem Desktop."
LangString DESC_Desktop ${LANG_ENGLISH} "Shortcut on the desktop."
LangString DESC_Auto ${LANG_GERMAN} "Paneldeck startet mit Windows minimiert im Tray."
LangString DESC_Auto ${LANG_ENGLISH} "Paneldeck starts with Windows, minimized in the tray."
LangString DESC_Ctx ${LANG_GERMAN} "Rechtsklick auf Ordner: Gruppe „Paneldeck“ mit „Terminal hier öffnen“ / „Claude hier starten“. Weitere Einträge: Einstellungen → Allgemein → Kontextmenü."
LangString DESC_Ctx ${LANG_ENGLISH} "Right-click a folder: group 'Paneldeck' with 'Open terminal here' / 'Start Claude here'. More entries: Settings → General → Context menu."
!insertmacro MUI_FUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecMain} $(DESC_Main)
  !insertmacro MUI_DESCRIPTION_TEXT ${SecDesktop} $(DESC_Desktop)
  !insertmacro MUI_DESCRIPTION_TEXT ${SecAutostart} $(DESC_Auto)
  !insertmacro MUI_DESCRIPTION_TEXT ${SecContext} $(DESC_Ctx)
!ifdef LANGPACK
  !insertmacro MUI_DESCRIPTION_TEXT ${SecPack} $(DESC_Pack)
!endif
!ifdef LLAMACPP
  !insertmacro MUI_DESCRIPTION_TEXT ${SecLlama} $(DESC_Llama)
!ifdef FULL
  !insertmacro MUI_DESCRIPTION_TEXT ${SecCudaPack} $(DESC_CudaPack)
!endif
!endif
!ifdef SDCPP
  !insertmacro MUI_DESCRIPTION_TEXT ${SecSd} $(DESC_Sd)
!endif
!insertmacro MUI_FUNCTION_DESCRIPTION_END

; Daten an anderen Orten, Übersichtsseite, Übernahme (#472) – hinter den Sections (braucht ${SecMain} usw.)
!include "data-finder.nsh"

; Steht hinter den Sections, damit ${SecDesktop}/${SecContext} bekannt sind.
Function .onInit
  !insertmacro MUI_LANGDLL_DISPLAY
  ; Stilles Update über eine bestehende Installation (Selbst-Update aus Paneldeck: /S /D=<ordner>): die bisherige Auswahl
  ; beibehalten, statt die Standardauswahl erneut anzuwenden – eine gelöschte Desktop-Verknüpfung oder ein abgeschaltetes
  ; Kontextmenü kommen nicht zurück. Autostart ist ohnehin abgewählt und bleibt, wie er ist.
  ${If} ${Silent}
  ${AndIf} ${FileExists} "$INSTDIR\paneldeck.exe"
    ${IfNot} ${FileExists} "$DESKTOP\Paneldeck.lnk"
      !insertmacro UnselectSection ${SecDesktop}
    ${EndIf}
    ; Kontextmenü (#525): bis 3.10 flacher Eintrag (…\Paneldeck\command), seit 3.11.0 Gruppe mit PaneldeckCommand.
    !insertmacro PD_CTX_MANAGED
    ${If} $0 != "1"
      ClearErrors
      ReadRegStr $0 HKCU "Software\Classes\Directory\shell\Paneldeck\command" ""
      ${If} ${Errors}
        !insertmacro UnselectSection ${SecContext}
      ${EndIf}
    ${EndIf}
!ifdef LANGPACK
    ; Full: Sprachpaket ist standardmäßig angehakt; bei einem stillen Update über eine Installation ohne Paket bleibt es weg,
    ; mit installiertem Paket wird es mitgenommen. (Lite hat diese Komponente nicht und lässt langpack\ unberührt.)
    ${If} ${FileExists} "$INSTDIR\langpack\tools\*.*"
      !insertmacro SelectSection ${SecPack}
    ${Else}
      !insertmacro UnselectSection ${SecPack}
    ${EndIf}
!endif
!ifdef LLAMACPP
    ; installierte llama.cpp-Komponente beim stillen Update mitnehmen (#404)
    ${If} ${FileExists} "$INSTDIR\llamacpp\cpu\llama-server.exe"
    ${OrIf} ${FileExists} "$INSTDIR\llamacpp\vulkan\llama-server.exe"
      !insertmacro SelectSection ${SecLlama}
!ifdef FULL
    ${Else}
      !insertmacro UnselectSection ${SecLlama}
!endif
    ${EndIf}
!endif
!ifdef SDCPP
    ; stable-diffusion.cpp (#483, nur Full): beim stillen Update nur mitnehmen, wenn schon installiert
    ${If} ${FileExists} "$INSTDIR\sdcpp\cpu\sd-server.exe"
    ${OrIf} ${FileExists} "$INSTDIR\sdcpp\vulkan\sd-server.exe"
      !insertmacro SelectSection ${SecSd}
    ${Else}
      !insertmacro UnselectSection ${SecSd}
    ${EndIf}
!endif
  ${EndIf}
  ; Fehlende Komponenten zusätzlich wählen (Selbst-Update mit den Häkchen „nachinstallieren“): /WITH=llamacpp,langpack,sdcpp vor
  ; /D=. Ohne den Schalter bleibt es genau wie oben (still: nur schon installierte Komponenten); eine Komponente, die dieser
  ; Installer nicht enthält (Sprachpaket im normalen Installer), wird übergangen.
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/WITH=" $R1
  ${IfNot} ${Errors}
!ifdef LLAMACPP
    ${StrStr} $R2 ",$R1," ",llamacpp,"
    ${If} $R2 != ""
      !insertmacro SelectSection ${SecLlama}
    ${EndIf}
!endif
!ifdef LANGPACK
    ${StrStr} $R2 ",$R1," ",langpack,"
    ${If} $R2 != ""
      !insertmacro SelectSection ${SecPack}
    ${EndIf}
!endif
!ifdef SDCPP
    ${StrStr} $R2 ",$R1," ",sdcpp,"
    ${If} $R2 != ""
      !insertmacro SelectSection ${SecSd}
    ${EndIf}
!endif
  ${EndIf}
FunctionEnd

Section "un.$(NAME_UnMain)" SecUnMain
  SectionIn RO
  ; Globale Claude-Hooks entfernen, solange die .exe noch da ist
  ExecWait '"$INSTDIR\paneldeck.exe" --uninstall-hooks'
  ; Noch laufende/geladene Dateien (Paneldeck oder eine OpenConsole.exe läuft) werden per /REBOOTOK vorgemerkt.
  Delete /REBOOTOK "$INSTDIR\paneldeck.exe"
  Delete /REBOOTOK "$INSTDIR\paneldeck.exe.old*"
  Delete /REBOOTOK "$INSTDIR\conpty.dll"
  Delete /REBOOTOK "$INSTDIR\conpty.dll.old*"
  Delete /REBOOTOK "$INSTDIR\OpenConsole.exe"
  Delete /REBOOTOK "$INSTDIR\OpenConsole.exe.old*"
  Delete /REBOOTOK "$INSTDIR\paneldeck-ls.exe"
  Delete /REBOOTOK "$INSTDIR\paneldeck-ls.exe.old*"
  Delete /REBOOTOK "$INSTDIR\pdfium.dll"
  Delete /REBOOTOK "$INSTDIR\pdfium.dll.old*"
  ; Windows-11-Kontextmenü (#525): das Paket hat --uninstall-hooks oben schon abgemeldet
  Delete /REBOOTOK "$INSTDIR\paneldeck_shell.dll"
  Delete /REBOOTOK "$INSTDIR\paneldeck_shell.dll.old*"
  Delete "$INSTDIR\paneldeck-shell.msix"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\README.de.md"
  Delete "$INSTDIR\Changelog.md"
  Delete "$INSTDIR\Changelog.de.md"
  Delete "$INSTDIR\THIRD_PARTY.md"
  Delete "$INSTDIR\THIRD_PARTY_LICENSES.txt"
  Delete "$INSTDIR\LICENSE"
  Delete "$INSTDIR\licenses\LICENSE-Cascadia.txt"
  Delete "$INSTDIR\licenses\LICENSE-NotoColorEmoji.txt"
  Delete "$INSTDIR\licenses\LICENSE-Lucide.txt"
  Delete "$INSTDIR\licenses\LICENSE-ConPTY.txt"
  Delete "$INSTDIR\licenses\NOTICE-ConPTY.md"
  Delete "$INSTDIR\licenses\LICENSE-PDFium.txt"
  RMDir "$INSTDIR\licenses"
  ; Sprachpaket (#368): der Ordner gehört Paneldeck, ebenso Reste eines abgebrochenen bzw. nicht aufgeräumten Tauschs (G4)
  RMDir /r /REBOOTOK "$INSTDIR\langpack"
  RMDir /r /REBOOTOK "$INSTDIR\langpack.old"
  RMDir /r /REBOOTOK "$INSTDIR\langpack.new"
  ; llama.cpp-Komponente (#404; auch wenn zuletzt der normale Installer lief). Selbst gefüllte CUDA-Ordner bleiben, wenn
  ; darin etwas liegt (Dateien des Nutzers).
  RMDir /r /REBOOTOK "$INSTDIR\llamacpp\cpu"
  RMDir /r /REBOOTOK "$INSTDIR\llamacpp\vulkan"
  Delete "$INSTDIR\llamacpp\llamacpp.json"
  Delete "$INSTDIR\llamacpp\LICENSES.txt"
  Delete "$INSTDIR\llamacpp\.content-sha256"
  ; Zwischenordner von „llama.cpp installieren“ bzw. dem Update (enthalten nie die CUDA-Ordner des Nutzers)
  RMDir /r /REBOOTOK "$INSTDIR\llamacpp.old"
  RMDir /r /REBOOTOK "$INSTDIR\llamacpp.new"
  ; Reste eines abgebrochenen Tauschs dieses Installers (G14)
  RMDir /r /REBOOTOK "$INSTDIR\llamacpp\cpu.new"
  RMDir /r /REBOOTOK "$INSTDIR\llamacpp\cpu.old"
  RMDir /r /REBOOTOK "$INSTDIR\llamacpp\vulkan.new"
  RMDir /r /REBOOTOK "$INSTDIR\llamacpp\vulkan.old"
  Delete "$INSTDIR\llamacpp\llamacpp.json.new"
  Delete "$INSTDIR\llamacpp\LICENSES.txt.new"
  ; CUDA-Paket (#482): gehört Paneldeck (Laufzeit in cuda, CUDA-Build in llamacpp\cuda), samt Resten eines Tauschs und der
  ; Anforderung des Full-Installers. Die selbst gefüllten Ordner cuda12/cuda13 bleiben, wenn darin etwas liegt.
  RMDir /r /REBOOTOK "$INSTDIR\cuda"
  RMDir /r /REBOOTOK "$INSTDIR\cuda.new"
  RMDir /r /REBOOTOK "$INSTDIR\cuda.old"
  RMDir /r /REBOOTOK "$INSTDIR\.cuda-pack.check"
  RMDir /r /REBOOTOK "$INSTDIR\llamacpp\cuda"
  RMDir /r /REBOOTOK "$INSTDIR\llamacpp\cuda.new"
  RMDir /r /REBOOTOK "$INSTDIR\llamacpp\cuda.old"
  Delete "$INSTDIR\cuda-pack.request"
  RMDir "$INSTDIR\llamacpp\cuda12"
  RMDir "$INSTDIR\llamacpp\cuda13"
  RMDir "$INSTDIR\llamacpp"
  ; stable-diffusion.cpp-Komponente (#483; auch wenn zuletzt der Lite-Installer lief), samt Resten eines abgebrochenen Tauschs.
  ; Selbst gefüllte CUDA-Ordner (cuda, cuda12, cuda13) bleiben, wenn darin etwas liegt (Dateien des Nutzers).
  RMDir /r /REBOOTOK "$INSTDIR\sdcpp\cpu"
  RMDir /r /REBOOTOK "$INSTDIR\sdcpp\vulkan"
  RMDir /r /REBOOTOK "$INSTDIR\sdcpp\cpu.new"
  RMDir /r /REBOOTOK "$INSTDIR\sdcpp\cpu.old"
  RMDir /r /REBOOTOK "$INSTDIR\sdcpp\vulkan.new"
  RMDir /r /REBOOTOK "$INSTDIR\sdcpp\vulkan.old"
  Delete "$INSTDIR\sdcpp\sdcpp.json"
  Delete "$INSTDIR\sdcpp\LICENSES.txt"
  Delete "$INSTDIR\sdcpp\.content-sha256"
  Delete "$INSTDIR\sdcpp\sdcpp.json.new"
  Delete "$INSTDIR\sdcpp\LICENSES.txt.new"
  ; CUDA-Paket für Bilder (#483, von Paneldeck nach sdcpp\cuda geladen): nur mit seiner Info-Datei ganz entfernen; ein selbst
  ; gefüllter Ordner ohne sie bleibt (wie cuda12/cuda13: RMDir nur, wenn leer)
  ${If} ${FileExists} "$INSTDIR\sdcpp\cuda\cuda-pack-sd.json"
    RMDir /r /REBOOTOK "$INSTDIR\sdcpp\cuda"
  ${EndIf}
  RMDir /r /REBOOTOK "$INSTDIR\sdcpp\cuda.new"
  RMDir /r /REBOOTOK "$INSTDIR\sdcpp\cuda.old"
  RMDir "$INSTDIR\sdcpp\cuda"
  RMDir "$INSTDIR\sdcpp\cuda12"
  RMDir "$INSTDIR\sdcpp\cuda13"
  RMDir "$INSTDIR\sdcpp"
  Delete "$INSTDIR\Uninstall.exe"
  Delete "$SMPROGRAMS\Paneldeck\Paneldeck.lnk"
  Delete "$SMPROGRAMS\Paneldeck\Uninstall Paneldeck.lnk"
  Delete "$SMPROGRAMS\Paneldeck\Paneldeck deinstallieren.lnk"
  RMDir "$SMPROGRAMS\Paneldeck"
  Delete "$DESKTOP\Paneldeck.lnk"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Paneldeck"
  DeleteRegKey HKCU "Software\Classes\Directory\shell\Paneldeck"
  DeleteRegKey HKCU "Software\Classes\Directory\shell\PaneldeckClaude"
  DeleteRegKey HKCU "Software\Classes\Directory\Background\shell\Paneldeck"
  DeleteRegKey HKCU "Software\Classes\Directory\Background\shell\PaneldeckClaude"
  ; Explorer-Eintrag "In Paneldeck-Editor oeffnen" fuer alle Dateien (#54, bis 3.10)
  DeleteRegKey HKCU "Software\Classes\*\shell\PaneldeckEdit"
  ; Datei-Gruppe "Paneldeck" (#525); die Eintraege fuer das Windows-11-Menue liegen unter Software\Paneldeck\ShellMenu
  DeleteRegKey HKCU "Software\Classes\*\shell\Paneldeck"
  ; Als Standardprogramm (#464): die Dateitypen entfernt --uninstall-hooks, Capabilities liegt unter Software\Paneldeck
  DeleteRegValue HKCU "Software\RegisteredApplications" "Paneldeck"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Paneldeck"
  DeleteRegKey HKCU "Software\Paneldeck"
SectionEnd

; Daten (Einstellungen, Verläufe) nur auf Wunsch löschen (#472: Komponente, nicht angehakt; im stillen Modus nie) – und
; nur nach einer Sicherung nach Paneldeck-Backups (<zeit>-pre-uninstall; Paneldeck räumt sie nicht auf). Scheitert die
; Sicherung, bleiben die Daten. Läuft Paneldeck noch auf dem Datenordner (oder einem Profil darin: instance.lock
; gesperrt), wird weder gesichert noch gelöscht – sonst wäre die Kopie der offenen Datenbank unsicher und der Ordner
; danach nur halb gelöscht.
Section /o "un.$(NAME_UnData)" SecUnData
  ${If} ${FileExists} "$INSTDIR\paneldeck-data\*.*"
    Call un.PdDataBusy
    ${If} $PdBusy != ""
      MessageBox MB_OK|MB_ICONSTOP "$(STR_UnDataBusy)$\n$\n$PdBusy" /SD IDOK
    ${Else}
      StrCpy $PdBkSuffix "-pre-uninstall"
      Call un.PdCopyData
      ${If} $PdBkFail != ""
        MessageBox MB_OK|MB_ICONSTOP "$(STR_UnBackupFail)$\n$\n$PdBkFail$\n$\n-> $PdBkDest" /SD IDOK
      ${Else}
        DetailPrint "paneldeck-data -> $PdBkDest"
        RMDir /r "$INSTDIR\paneldeck-data"
      ${EndIf}
    ${EndIf}
  ${EndIf}
SectionEnd

Section "-un.Finish"
  RMDir "$INSTDIR"
SectionEnd

!insertmacro MUI_UNFUNCTION_DESCRIPTION_BEGIN
  !insertmacro MUI_DESCRIPTION_TEXT ${SecUnMain} $(DESC_UnMain)
  !insertmacro MUI_DESCRIPTION_TEXT ${SecUnData} $(DESC_UnData)
!insertmacro MUI_UNFUNCTION_DESCRIPTION_END
