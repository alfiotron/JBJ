# Piano di Implementazione — Hot Folder Multipli FIFO in JBJ

## Obiettivo

Aggiungere a JBJ il supporto completo agli **Hot Folder** per flussi di prestampa non presidiati:

- Gestione di **uno o più Hot Folder**, ciascuno associato a una **cartella radice** (dentro cui JBJ crea e mantiene automaticamente `IN`, `OUT`, `DONE`, `WARNING`, `ERROR`) e configurato con un **profilo di opzioni indipendente** (stampante, algoritmo, dithering, neri pieni, inchiostro K, DeviceGray, fuori taglio, grigi al tratto, verifica conformità, debug, prefisso opzionale).
- Esecuzione rigorosamente **un processo alla volta in ordine FIFO** (_first-in, first-out_) globale tra tutti gli Hot Folder e il lavoro manuale, così da mantenere il consumo di memoria entro il budget di un singolo lavoro (`memory::engine_budget()`).
- Smistamento sicuro e atomico dei PDF senza **mai sovrascrivere** file esistenti (numerazione progressiva automatica `nome (2).pdf`, accoppiata al relativo `.log`).
- **Riorganizzazione della finestra principale** per mostrare e configurare gli Hot Folder direttamente lì, con barra di avanzamento in tempo reale degli Hot Folder al lavoro visibile anche mentre si usa la vista manuale.
- Con almeno un Hot Folder attivo, la chiusura della finestra non termina JBJ: l'applicazione resta in ascolto nella **taskbar / Dock** fino al comando esplicito **Esci (`QUIT`, `⌘Q` / `Ctrl+Q`)**.

---

## Scelte Architetturali da Confermare

> [!IMPORTANT]
> **Smistamento nelle 5 sottocartelle (`IN`, `OUT`, `DONE`, `WARNING`, `ERROR`)**
>
> - **Accettato senza avvisi** → il PDF elaborato (o copiato intatto al byte se già conforme al 100%) va in **`OUT/`**, e il PDF sorgente viene spostato in **`DONE/`**. In `OUT/` entrano esclusivamente PDF pronti per la stampa senza anomalie né file temporanei.
> - **Completato con avvisi (`WARNING`)** → nulla viene messo in `OUT/`. Il PDF elaborato viene messo in **`WARNING/<nome>.pdf`** insieme al rapporto **`WARNING/<nome>.log`** (con l'elenco chiaro delle pagine/immagini da verificare), mentre il sorgente viene archiviato in **`DONE/`**. Condizioni che attivano `WARNING`: pagine lasciate intatte per formati 1-bit non supportati (es. `JBIG2`), pagine con contenuto illeggibile lasciate intatte, immagini non supportate lasciate intatte, immagini `BI … EI` in linea o bitmap in font Type 3 / maschere non modificabili, pagine non verificabili dal controllo di presenza.
> - **Errore bloccante (`ERROR`)** → nulla viene messo in `OUT/`. Il PDF sorgente viene spostato in **`ERROR/<nome>.pdf`** insieme al rapporto **`ERROR/<nome>.log`** (errore leggibile + dettaglio tecnico e righe del diario di quel lavoro).

> [!NOTE]
> **Staging atomico anti-corruzione e recupero automatico**
> Mentre un file è in lavorazione, JBJ lo sposta in una sottocartella nascosta `<radice>/IN/.jbj_processing/` (ignorata dal watcher e da eventuali RIP esterni) e scrive lì anche l'output provvisorio prima del `rename` finale verso `OUT/` o `WARNING/`. Se JBJ viene chiuso con `QUIT` o si interrompe per mancanza di corrente durante un lavoro, nessun file parziale finisce in `OUT/` e il PDF in corso viene rimesso in `IN/` per essere ripreso al riavvio.

```mermaid
flowchart LR
    IN["IN (arrivo PDF + attesa fine copia)"] --> STAGE[".jbj_processing (lavoro attivo FIFO)"]
    STAGE -->|"OK senza avvisi"| OUT["OUT (solo PDF accettati)"]
    STAGE -->|"OK senza avvisi (sorgente)"| DONE["DONE (originali processati)"]
    STAGE -->|"Completato con avvisi"| WARN["WARNING (PDF + .log avvisi)"]
    STAGE -->|"Completato con avvisi (sorgente)"| DONE
    STAGE -->|"Errore bloccante"| ERR["ERROR (PDF originale + .log errore)"]
    STAGE -->|"Interrotto / QUIT"| IN
```

---

## Modifiche Proposte

### 1. Utilità Disco, Numerazione Accoppiata e Diario per Singolo Lavoro

#### [MODIFY] [disk.rs](file:///Users/alberto/jbj/src-tauri/src/disk.rs)

- Aggiungere `free_paired_stem(dir: &Path, stem: &str, exts: &[&str]) -> String` che trova il primo nome libero (`Libro`, `Libro (2)`, `Libro (3)`, …) tale che **nessuna** delle estensioni associate (es. `.pdf` e `.log`, ed eventuale `_jbj_debug`) esista già nella cartella di destinazione: così `Libro (2).pdf` e `Libro (2).log` in `WARNING/` ed `ERROR/` hanno sempre lo stesso numero e non sovrascrivono mai file precedenti.
- Aggiungere `move_file_safe(src: &Path, dst: &Path) -> std::io::Result<()>`: esegue `fs::rename` atomico (immediato all'interno della stessa cartella radice) con fallback `copy` + `sync_all` + `remove_file` in caso di volumi diversi (`EXDEV`).

#### [MODIFY] [log.rs](file:///Users/alberto/jbj/src-tauri/src/log.rs)

- Estendere `Log` con un buffer opzionale in memoria (`captured: Option<Mutex<Vec<String>>>`), attivato per i lavori Hot Folder tramite `Log::open_capturing(dir, verbose)`:
    - Continua a scrivere sul diario generale `jbj.log` (con rotazione a 2 MB) come oggi.
    - Raccoglie le righe con timestamp di quel singolo PDF (`take_lines(&self) -> Vec<String>`) per allegarle ai file `.log` salvati in `ERROR/` e `WARNING/`, liberando subito il buffer a fine lavoro.

---

### 2. Modello Impostazioni e Profili per Cartella

#### [MODIFY] [settings.rs](file:///Users/alberto/jbj/src-tauri/src/settings.rs)

- Aggiungere la struct `HotFolder` (serializzata `camelCase` con `#[serde(default)]` in `Settings::hot_folders: Vec<HotFolder>`):
    ```rust
    #[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
    #[serde(rename_all = "camelCase", default)]
    pub struct HotFolder {
        pub id: String,
        pub name: String,
        pub enabled: bool,
        /// Cartella radice che contiene IN, OUT, DONE, WARNING, ERROR.
        pub path: String,
        /// Prefisso opzionale per il file in OUT / WARNING (predefinito "" = stesso nome dell'originale).
        pub output_prefix: String,
        /// Stampante associata per nome + fallback X/Y dpi (non si sposta se si riordinano/rimuovono altre stampanti).
        pub printer_name: String,
        pub printer_x: f64,
        pub printer_y: f64,
        // Opzioni di elaborazione indipendenti per questa cartella:
        pub enable_resize: bool,
        pub enable_remove_strips: bool,
        pub grayscale: bool,
        pub adaptive_downscale: bool,
        pub black_lift: f32,
        pub algorithm: String,
        pub dither_mode: String,
        pub anti_alias: f32,
        pub anti_alias_max: f32,
        pub lighten_solid_blacks: bool,
        pub black_coverage: f64,
        pub black_relief_edge_keep_pixels: u32,
        pub black_relief_min_solid_area_pixels: u32,
        pub solid_black_threshold: u32,
        pub mask_black_level: f32,
        pub rewrite_black: bool,
        pub device_gray: bool,
        pub conformance_check: bool,
        pub debug: bool,
    }
    ```
- In `HotFolder`:
    - `sanitize(&mut self, printers: &[Printer])`: valida tutti i range numerici con le stesse regole di `Settings::sanitize` (accettando però `output_prefix` vuoto `""`, filtrando i separatori di percorso), garantisce ID univoci e sincronizza `printer_x`/`printer_y` se `printer_name` è presente in `printers`.
    - `to_job_settings(&self, language: &str) -> Settings`: costruisce un `Settings` isolato per passare la configurazione della singola cartella direttamente a `job::run`.
- In `Settings`:
    - `Settings::reset()` mantiene intatti `hot_folders` (oltre a `language`, `last_path`, `recent_files`) così il ripristino delle opzioni manuali non cancella le code configurate in produzione.
    - `Settings::changes_manual_processing(&self, next: &Settings) -> bool`: ignora le modifiche a `hot_folders` durante il controllo di blocco di un lavoro manuale, e viceversa consente di modificare la configurazione di un Hot Folder anche mentre un lavoro è in corso (il lavoro attivo usa lo snapshot preso alla partenza; le modifiche valgono dal PDF successivo).
    - Validazione dei percorsi radice: impedisce che due Hot Folder puntino alla stessa cartella radice o uno dentro le sottocartelle dell'altro.

---

### 3. Motore Job (Pass-through Intatto) e Coordinatore FIFO Hot Folder

#### [MODIFY] [job.rs](file:///Users/alberto/jbj/src-tauri/src/job.rs)

- Aggiungere `pub copy_if_unchanged: bool` a `JobInput` (`false` in manuale, `true` per Hot Folder):
    - Dopo `scan::load`, `scan::scan_cancellable` e `verify_image_stream` (così i PDF cifrati, vuoti, illeggibili o con immagini corrotte vengono comunque intercettati e mandati in `ERROR`, e gli eventuali JBIG2/avvisi vengono rilevati), se **nessuna immagine o pagina richiede modifiche** (`work.is_empty() && to_remove.is_empty() && in_place.is_empty() && form_swaps.is_empty()`), copia il file originale byte per byte su `.jbjtmp` con `sync_all()` + verifica `%%EOF` + `rename` senza riseralizzare inutilmente con `lopdf` (preservando anche eventuali firme digitali e struttura originale).
- Aggiungere `Summary::has_warnings(&self) -> bool` che restituisce `true` se una tra `untouched_pages`, `unreadable_pages`, `presence_unverified_pages` non è vuota oppure `left_unsupported > 0 || inline_images > 0 || special_bitmaps > 0`.

#### [NEW] [hotfolder.rs](file:///Users/alberto/jbj/src-tauri/src/hotfolder.rs)

Modulo dedicato che gestisce monitoraggio cartelle, coda FIFO, esecuzione singola condivisa e reportistica:

1. **Slot di esecuzione globale unico (`ExecutionArbiter`)**:
    - Garantisce a livello di processo che **al massimo 1 job PDF** (manuale oppure Hot Folder) giri in un dato istante.
    - Se parte un lavoro manuale, il worker Hot Folder attende il rilascio dello slot senza consumare RAM; se un Hot Folder sta lavorando, il pulsante manuale _Avvia_ mostra che c'è un Hot Folder in elaborazione (con possibilità di mettere in pausa la coda o attendere la fine del PDF corrente).
2. **Creazione automatica struttura e recupero all'avvio**:
    - Per ogni Hot Folder attivo assicura l'esistenza di `IN/`, `OUT/`, `DONE/`, `WARNING/`, `ERROR/`.
    - All'avvio di JBJ controlla `IN/.jbj_processing/`: eventuali input rimasti a metà da un arresto anomalo vengono riportati in `IN/` (numerati se necessario) e gli output temporanei rimossi.
3. **Scansione `IN/` compatibile anche con dischi di rete SMB/NAS + controllo stabilità file**:
    - Un singolo thread leggero in background svegliato da `Condvar` (immediato al cambio impostazioni o ogni `1 s`) ispeziona `IN/` delle cartelle abilitate.
    - Ignora file nascosti (`.DS_Store`, `._*`, `.jbj_processing`), temporanei (`~$*`, `*.tmp`, `*.part`, `*.jbjtmp`) e file non `.pdf` (case-insensitive).
    - **Controllo fine copia (settling)**: traccia `(dimensione, mtime)` di ogni nuovo PDF in arrivo; un file entra in coda pronta solo quando dimensione e data di modifica sono rimaste stabili per almeno `1,5 s` consecutivi e il file è apribile in lettura (su Windows verifica assenza di lock di scrittura attivo).
    - **Ordine rigorosamente FIFO**: all'avvio ordina i file già presenti per `mtime` crescente; durante l'ascolto assegna un numero di sequenza monotono all'arrivo, condiviso tra tutti gli Hot Folder attivi.
4. **Esecuzione e smistamento atomico**:
    - Sposta `IN/<file>.pdf` → `IN/.jbj_processing/in_<seq>_<file>.pdf` ed esegue `job::run` verso `IN/.jbj_processing/out_<seq>_<file>.pdf`, emettendo eventi Tauri `hotfolder-state` e `hotfolder-progress` (con throttling a 60 ms come il job manuale).
    - Smista in `OUT` + `DONE`, oppure `WARNING` (+ `.log`) + `DONE`, oppure `ERROR` (+ `.log`), sempre con `free_output_path` / `free_paired_stem` e pulizia di `.jbj_processing` (eventuale cartella `_jbj_debug` spostata in `DONE/`, `WARNING/` o `ERROR/`, mai in `OUT/`).
    - Mantiene in memoria gli ultimi 50 esiti della sessione (`HotFolderHistoryEntry`: timestamp, cartella, file, esito `accepted` | `warning` | `error`, durata, riepilogo/messaggio, percorso PDF e percorso `.log`) e i conteggi file delle 5 sottocartelle per ogni Hot Folder.

---

### 4. Ciclo di Vita Finestra (Taskbar / Dock e Comando QUIT), Menu e Comandi Tauri

#### [MODIFY] [menu.rs](file:///Users/alberto/jbj/src-tauri/src/menu.rs)

- Sostituire `PredefinedMenuItem::quit` con una voce esplicita `MenuItem::with_id(app, "quit", t("quit"), true, Some("CmdOrCtrl+Q"))` così JBJ distingue in modo inequivocabile il comando **QUIT** (`⌘Q` su macOS, `Ctrl+Q` / menu su Windows e Linux) dalla semplice chiusura della finestra (`×` / `⌘W` / `Alt+F4`).
- Aggiungere nel menu _Finestra_ la voce `Mostra JBJ` (`show_main`) per riaprire rapidamente la finestra principale su macOS quando è nascosta nel Dock, e nel menu _Archivio_ / _JBJ_ l'accesso rapido alla vista _Hot Folder_.

#### [MODIFY] [lib.rs](file:///Users/alberto/jbj/src-tauri/src/lib.rs)

- Passare da `.run(...)` diretto a `.build(...)?.run(|app, event| { ... })` per gestire gli eventi ciclo di vita:
    - **`WindowEvent::CloseRequested` sulla finestra `"main"`**:
        - Se `explicit_quit` è falso **e** c'è almeno un Hot Folder attivo (`enabled == true`): chiama `api.prevent_close()`, su **Windows e Linux** minimizza la finestra nella taskbar (`win.minimize()`), su **macOS** la nasconde mantenendo l'app attiva nel Dock (`win.hide()`), ed emette una notifica nel log.
        - Se nessun Hot Folder è attivo: chiude normalmente l'applicazione.
    - **`RunEvent::Reopen` (macOS clic sull'icona nel Dock)**: mostra e porta in primo piano la finestra `"main"` (`win.show()`, `win.unminimize()`, `win.set_focus()`).
    - **Comando `"quit"` dal menu (`⌘Q` / `Ctrl+Q`) e `RunEvent::ExitRequested` (es. _Esci_ dal menu contestuale del Dock/taskbar)**: imposta `explicit_quit = true`, ferma il worker Hot Folder annullando in modo pulito l'eventuale PDF in corso (ripristinando il file da `.jbj_processing/` a `IN/` e rimuovendo `.jbjtmp`), quindi chiude l'app.
- Nuovi comandi Tauri:
    - `get_hotfolder_snapshot() -> HotFolderSnapshot` (stato corrente: lavoro attivo + progresso, coda FIFO in attesa, conteggi sottocartelle `IN`/`OUT`/`DONE`/`WARNING`/`ERROR` per ogni Hot Folder, storico recente, stato pausa globale).
    - `set_hotfolders_paused(paused: bool) -> HotFolderSnapshot` (pausa/riprendi globale dell'ascolto).
    - `stop_hotfolder_job()` (interrompe il lavoro Hot Folder in corso rimettendo il PDF in `IN/` e mettendo in pausa la coda).
    - `clear_hotfolder_history()` (pulisce l'elenco attività recente della sessione).
    - `ensure_hotfolder_dirs(path: String) -> Result<(), String>` (crea subito `IN`, `OUT`, `DONE`, `WARNING`, `ERROR` alla scelta della cartella e verifica i permessi di scrittura).

---

### 5. Riorganizzazione della Finestra Principale e Localizzazione IT/EN

```mermaid
flowchart TD
    subgraph Finestra Principale JBJ
        TB["Barra Strumenti Unificata: Titolo/Stato | Selettore Manuale / Hot Folder | Azioni contestuali"]
        subgraph Vista Manuale
            SIDE_M["Sidebar: Opzioni lavoro singolo"]
            MAIN_M["Area principale: Documento + Progresso + Fasi + Piano analisi"]
            HF_STRIP["Scheda Hot Folder Live (sempre visibile se configurati): interruttori cartelle + Progress Bar live del job Hot Folder attivo"]
        end
        subgraph Vista Hot Folder
            SIDE_HF["Sidebar: Elenco Hot Folder (+ / − / On-Off) + Tutte le opzioni della cartella selezionata"]
            MAIN_HF["Area principale: Cartella selezionata con pulsanti rapidi IN / OUT / DONE / WARNING / ERROR + Progress Bar e Fasi del job FIFO attivo + Coda in attesa + Storico esiti e link ai .log"]
        end
    end
    TB --> Vista Manuale
    TB --> Vista Hot Folder
```

#### [MODIFY] [index.html](file:///Users/alberto/jbj/index.html)

- Nella `.toolbar` unificata aggiungere un **controllo segmentato in stile macOS** (`Manuale` | `Hot Folder` con badge numerico/indicatore quando attivo o con avvisi/errori).
- **In vista `Manuale`**:
    - Mantenere intatti sidebar e flusso attuale sul singolo PDF.
    - Aggiungere nell'area `.main` la **scheda live «Hot Folder»** (visibile non appena esiste almeno un Hot Folder, con link rapido _Configura Hot Folder…_ quando non ce ne sono): mostra ogni Hot Folder configurato (interruttore Attivo/Spento, stampante, badge file in coda / `WARNING` / `ERROR`) e, quando un Hot Folder sta elaborando un PDF, mostra direttamente lì la **barra di avanzamento determinata** con nome cartella, nome PDF, fase corrente (`Immagine n di N`), percentuale e tempo residuo.
- **In vista `Hot Folder`**:
    - **Sidebar sinistra**: in alto l'elenco degli Hot Folder con pulsanti `+` (inizializza un nuovo Hot Folder copiando le opzioni correnti e aprendo subito il selettore della cartella radice) e `−`, più interruttore On/Off rapido; subito sotto, racchiuse sotto l'intestazione `Opzioni di «<Nome>»`, tutte le impostazioni specifiche di quella cartella (Nome, Cartella radice + _Cambia…_, Prefisso file opzionale, Stampante, Ricampionamento inclusi AA min/max e Black lift, Neri pieni inclusi parametri di bordo/area/soglia, Valore K, DeviceGray, Pagina, Verifica conformità, Debug).
    - **Area destra**:
        1. **Scheda cartella selezionata**: percorso radice e 5 pulsanti-contatore cliccabili (`IN`, `OUT`, `DONE`, `WARNING`, `ERROR`) che aprono la rispettiva sottocartella nel Finder / Esplora file (evidenziando in arancione `--warn` `WARNING > 0` e in rosso `--accent` `ERROR > 0`), più nota informativa sul funzionamento in background nella taskbar/Dock.
        2. **Scheda elaborazione FIFO in corso + Fasi + Coda d'attesa**: identica per chiarezza a quella manuale (barra di avanzamento, percentuale, contatore immagini, fasi con spunta/spinner, pulsante _Pausa coda_), seguita dall'elenco ordinato FIFO dei PDF in attesa tra tutte le cartelle.
        3. **Scheda Attività recente**: elenco degli ultimi PDF processati (`Accettato → OUT`, `Avviso → WARNING`, `Errore → ERROR`) con pulsanti rapidi _Mostra PDF_ e _Apri log_ per ispezionare subito i `.log` di `WARNING` ed `ERROR`.

#### [MODIFY] [styles.css](file:///Users/alberto/jbj/src/styles.css)

- Stili coerenti con i token di sistema esistenti (tema chiaro e scuro automatici, contrasto ≥ 4.5:1, rispetto di `prefers-reduced-motion`) per il controllo segmentato in toolbar, la lista Hot Folder nella sidebar, i 5 badge sottocartelle (`IN`/`OUT`/`DONE`/`WARNING`/`ERROR`), la barra di avanzamento compatta degli Hot Folder nella vista manuale e la lista coda/storico.

#### [MODIFY] [settings-api.ts](file:///Users/alberto/jbj/src/settings-api.ts)

- Aggiungere l'interfaccia TypeScript `HotFolder`, `hotFolders: HotFolder[]` in `Settings` (con default `[]` e funzione helper `newHotFolderFromSettings(s: Settings)`), e il supporto alla modalità preview browser.

#### [NEW] [hotfolders.ts](file:///Users/alberto/jbj/src/hotfolders.ts)

- Logica UI degli Hot Folder: gestione CRUD delle cartelle, binding dei campi per singola cartella verso `saveSettings({ hotFolders })`, ascolto degli eventi `hotfolder-state` e `hotfolder-progress`, rendering sia della scheda live nella vista `Manuale` sia della vista completa `Hot Folder`.

#### [MODIFY] [main.ts](file:///Users/alberto/jbj/src/main.ts)

- Integrare il selettore di vista `Manuale` / `Hot Folder`, coordinare lo stato di `btnStart` quando lo slot globale è occupato da un job Hot Folder attivo, ed esportare le funzioni di formattazione errori/note (`jobErrorText`, note riepilogo) in modo che i messaggi UI e della vista Hot Folder siano identici.

#### [MODIFY] [it.json](file:///Users/alberto/jbj/src/i18n/it.json) & [en.json](file:///Users/alberto/jbj/src/i18n/en.json)

- Tutte le stringhe in italiano e inglese per la vista Hot Folder, le 5 cartelle, gli stati della coda FIFO, i messaggi di avviso/errore e l'indicazione di permanenza nella taskbar/Dock fino a `Esci`.

---

### 6. Versionamento e Documentazione Utente (regole `AGENTS.md`)

- Aggiornare [GUIDA_UTENTE.md](file:///Users/alberto/jbj/GUIDA_UTENTE.md) aggiungendo un capitolo dedicato agli **Hot Folder** (configurazione cartella radice, significato di `IN`, `OUT`, `DONE`, `WARNING`, `ERROR` e dei file `.log`, coda FIFO a singolo processo per la memoria, numerazione file omonimi, chiusura finestra con permanenza in taskbar/Dock e comando `Esci`).
- Aggiornare la versione di JBJ in sincrono su `package.json`, `package-lock.json`, `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock` e `src-tauri/tauri.conf.json` in base al conteggio finale dei file modificati (~15 file → incremento patch `0.2.43` → `0.2.44`).

---

## Piano di Verifica

### Test Automatici

1. **Unit test impostazioni e disco**:
    ```bash
    cargo test --manifest-path src-tauri/Cargo.toml --lib
    ```
    - Verifica round-trip JSON e retrocompatibilità con vecchi `settings.json` privi di `hotFolders`.
    - Verifica `HotFolder::sanitize`, risoluzione stampante per nome/fallback DPI, validazione cartelle radice sovrapposte e conservazione `hotFolders` su `Settings::reset()`.
    - Verifica `free_paired_stem` (numerazione sincronizzata di `<nome> (2).pdf` + `<nome> (2).log` senza sovrascrittura) e cattura righe in `Log`.
2. **Test end-to-end Hot Folder** ([src-tauri/tests/hotfolder.rs](file:///Users/alberto/jbj/src-tauri/tests/hotfolder.rs)):
    ```bash
    cargo test --manifest-path src-tauri/Cargo.toml --test hotfolder
    ```
    - **Caso Accettato (`OUT` + `DONE`)**: due Hot Folder attivi con risoluzioni diverse (es. `812,8 dpi` e `600 dpi`); inserimento di più PDF in `IN/` → verifica esecuzione seriale 1 alla volta in ordine FIFO, output ricampionati alle rispettive risoluzioni in `OUT/`, originali spostati in `DONE/`, `IN/` svuotata.
    - **Caso Già Conforme (0 modifiche)**: PDF già a risoluzione target → copia identica al byte in `OUT/` e originale in `DONE/`.
    - **Caso Omonimi**: inserimento ripetuto di `Libro.pdf` → verifica creazione di `Libro.pdf`, `Libro (2).pdf` sia in `OUT/` sia in `DONE/` senza mai sovrascrivere.
    - **Caso `WARNING`**: PDF contenente un'immagine `JBIG2Decode` (pagina intatta) → verifica che **`OUT/` resti vuota**, il PDF elaborato e `Libro.log` (con indicazione della pagina lasciata intatta) finiscano in `WARNING/`, e il sorgente in `DONE/`.
    - **Caso `ERROR`**: PDF cifrato o corrotto → verifica che **`OUT/` resti vuota** e che il PDF originale insieme a `Libro.log` (con descrizione dell'errore e log tecnico) finiscano in `ERROR/` (anche con omonimi `Libro (2).pdf` + `Libro (2).log`).
    - **Recupero crash**: file presente in `IN/.jbj_processing/` all'avvio → verifica ripristino automatico in `IN/` e successiva elaborazione.
3. **Suite completa di regressione e controllo tipi frontend**:
    ```bash
    cargo test --manifest-path src-tauri/Cargo.toml
    npm run build
    ```

### Verifica Manuale

1. Avviare l'app in sviluppo (`npm run dev:app`), creare due Hot Folder con stampanti e opzioni diverse: verificare la creazione automatica di `IN`, `OUT`, `DONE`, `WARNING`, `ERROR` su disco.
2. Copiare più PDF nelle cartelle `IN` mentre si osserva sia la vista **Hot Folder** sia la vista **Manuale**: verificare la barra di avanzamento live del job Hot Folder attivo, l'ordine FIFO e lo smistamento nei casi `OUT`+`DONE`, `WARNING` (+ `.log`) ed `ERROR` (+ `.log`).
3. Con un Hot Folder attivo, chiudere la finestra principale (`×` / `⌘W`): verificare che JBJ resti in ascolto nel Dock / taskbar continuando a processare nuovi PDF inseriti in `IN/`, che riaprendo dal Dock/taskbar torni la finestra aggiornata, e che premendo `⌘Q` / `Esci da JBJ` l'applicazione termini in modo pulito.
