# Piano di Implementazione — Verifica di Conformità Prestampa in JBJ

## Obiettivo

Aggiungere direttamente dentro l'app desktop **JBJ** una funzione opzionale di **Verifica di conformità** (`conformanceCheck`, **disattivata di default**), attivabile dalla nuova sezione **Conformità** nella barra laterale principale (e specchiata in _Impostazioni › Avanzate_).

Quando l'interruttore è attivo, prima di scrivere e rinominare il file PDF definitivo su disco, JBJ verifica in memoria tutte le pagine modificate usando **`hayro`**, un interprete e rasterizzatore PDF in puro Rust (`#![forbid(unsafe_code)]`, multipiattaforma macOS/Windows/Linux, completamente indipendente da `lopdf` e dal codice di scansione/riscrittura di JBJ), eseguendo **due controlli distinti**:

1. **Controllo 1 — PDF e livelli sovrapposti (testi, balloon, filetti, scontorni)**: nessun elemento sopra o attorno alla bitmap (dialoghi, balloon bianchi coprenti, cornici delle vignette, clipping path `W n`, font, immagini a colori) deve risultare spostato, alterato o coperto dalla bitmap reinserita.
2. **Controllo 2 — Combaciamento immagine originale / reinserita**: ogni bitmap ricampionata e reinserita deve combaciare con l'originale per posizione $(x, y)$, dimensioni, orientamento, specchiatura e polarità tonale.

Se anche una sola pagina non supera uno dei due controlli, JBJ applica la regola **fail-fast**: blocca il processo, **non salva alcun PDF** e mostra all'operatore il numero esatto della pagina e quale dei due controlli ha rilevato il problema (salvando anche le mappe visive di differenza in `*_jbj_debug/` quando **Debug** è attivo).

---

## Decisioni chiave per la revisione

> [!IMPORTANT]
> **Motore di rendering indipendente integrato (`hayro v0.9`)**: l'uso di `hayro` (con feature `embed-fonts` per i 14 font standard PDF oltre ai font incorporati CID/TrueType/CFF/Type3) evita qualsiasi dipendenza esterna sul Mac/PC dell'operatore (niente Ghostscript o librerie C/C++ da installare) e richiede `rust-version = "1.92"` in [Cargo.toml](file:///Users/alberto/jbj/src-tauri/Cargo.toml) (nell'ambiente di sviluppo è già installato `rustc 1.98.1`).

---

## Architettura dei due controlli

```mermaid
flowchart TD
    A["Riscrittura pagine e potatura oggetti in memoria"] --> B{"Verifica conformità attiva?"}
    B -- "No (default)" --> S["Salvataggio atomico .pdf.jbjtmp -> Processed_*.pdf"]
    B -- "Sì" --> C["Fase: Verifica di conformità (parallela con rayon sulle pagine modificate)"]
    C --> D["Controllo 1 (PDF / Livelli superiori): 1A. Render hayro senza bitmap -> 0 pixel diversi; 1B. Balloon bianchi e Z-order intatti"]
    D --> E["Controllo 2 (Immagine reinserita): 2A. Verifica CTM e bordi nello spazio pagina; 2B. Render anti-aliasato hayro -> picco NCC a shift (0,0) e griglia 8x8"]
    E -- "Tutte le pagine OK" --> S
    E -- "Errore su pagina X" --> F["BLOCCO FAIL-FAST: Nessun PDF salvato + Errore pagina X (+ TIFF diff se Debug attivo)"]
```

### Dettaglio tecnico di funzionamento

1. **Controllo 1 — Invarianza PDF, testi e balloon (`conformanceOverlay`)**
    - **Passo 1A — Isolamento livelli non-bitmap (tolleranza: `0` pixel di differenza)**:
        - Su due copie temporanee in memoria del documento (`orig_no_bmp` e `out_no_bmp`), tutti gli XObject immagine 1-bit toccati dal lavoro (e gli XObject 8-bit separati da _Grigi che sono tratto_ con i relativi residui `_gray`) vengono sostituiti con una **maschera stencil `1×1` completamente trasparente** (`/ImageMask true /Decode [0 1]`, byte `[0x80]`).
        - In questo modo `hayro` **esegue comunque per intero gli stream di pagina e di Form** (inclusi i blocchi `q <M> cm … /JBJ_Im Do Q` scritti da JBJ, tutti i `q`/`Q`, le risorse `/Font`, `/ColorSpace`, `/ExtGState`, i tracciati vettoriali e i balloon), ma senza disegnare i pixel della bitmap.
        - Le due pagine vengono renderizzate a `144 dpi` (`PixmapSettings { x_scale: 2.0, y_scale: 2.0, .. }`) e confrontate byte per byte: **qualsiasi differenza > 0 anche su un solo pixel** (una lettera mossa di `0,1 mm`, un font mancante, una `cm` o un colore usciti da `q…Q`) fa fallire immediatamente il Controllo 1.
    - **Passo 1B — Verifica Z-order, balloon coprenti e maschere di ritaglio (`W n`)**:
        - Confrontando il render completo della pagina prima (`orig_expected`, ossia l'originale meno le sole strisce fuori taglio rimosse intenzionalmente da `enableRemoveStrips`) e dopo (`out_full`), ogni nucleo interno bianco carta nell'originale (es. finestra `5×5 px` tutta bianca dentro un balloon che copre un retino nero, nei margini tra le vignette o fuori da un tracciato di ritaglio `W n`) deve restare bianco anche nell'output, e i glifi scuri stampati dentro i balloon bianchi devono mantenere la stessa luminanza.

2. **Controllo 2 — Combaciamento immagine originale / reinserita (`conformanceImage`)**
    - **Passo 2A — Geometria esatta nello spazio pagina**:
        - Verifica che il rettangolo posizionato di ciascuna immagine sostituita coincida con quello originale entro la tolleranza fisica di arrotondamento al pixel di macchina ($\frac{72}{\min(\text{DPI}_x,\text{DPI}_y)} + \varepsilon$ per immagini assiali; entro `0,6 pt` sul riquadro esterno e centro coincidente per immagini ruotate di angolo arbitrario il cui canvas cresce con `ceil`).
    - **Passo 2B — Registro visivo tramite `hayro` (`force_image_interpolation: true` a `144–216 dpi`)**:
        - Con `force_image_interpolation: true`, `hayro` usa `pic-scale` per mediare correttamente ad area i retini ad alta risoluzione in livelli di grigio continui:
            - **Picco di correlazione a shift zero ($\Delta x = 0, \Delta y = 0$)**: calcoliamo la correlazione incrociata normalizzata a media zero ($\text{NCC}(\delta_x, \delta_y)$) per tutti gli spostamenti $\delta_x, \delta_y \in [-6, +6]\text{ px}$. $\text{NCC}$ è matematicamente invariante al fattore lineare di _Inchiostro K_ (`maskBlackLevel`), diventa negativa se la polarità `/Decode` è invertita, e crolla se l'immagine è ruotata male, specchiata o stirata. Verifichiamo che $\text{NCC}(0,0)$ superi la soglia di fedeltà ($\ge 0.90$, o $\ge 0.82$ con _Retino blue noise_ / forti riduzioni) e che nessun offset $|\delta| \ge 2\text{ px}$ migliori sensibilmente $(0,0)$.
            - **Coerenza locale su griglia $8 \times 8$**: sul riquadro di ogni immagine confrontiamo la densità d'inchiostro cella per cella tenendo conto dei parametri attivi (`blackCoverage`, `maskBlackLevel`, `blackLift`, `adaptiveDownscale`), intercettando tagli parziali, quadranti scambiati o stiramenti asimmetrici.

---

## Proposed Changes

### Dipendenze e Configurazione Rust

#### [MODIFY] [Cargo.toml](file:///Users/alberto/jbj/src-tauri/Cargo.toml)

- Aggiornare `rust-version = "1.92"` (richiesto da `hayro 0.9`, compatibile con `rustc 1.98.1` installato) e versione pacchetto `0.2.21`.
- Aggiungere la dipendenza:
    ```toml
    hayro = { version = "0.9", features = ["embed-fonts"] }
    ```

#### [MODIFY] [settings.rs](file:///Users/alberto/jbj/src-tauri/src/settings.rs)

- Aggiungere a `Settings` il campo booleano `conformance_check: bool` (serializzato in JSON come `"conformanceCheck"` tramite `#[serde(rename_all = "camelCase", default)]`), con valore predefinito **`false`** in `Settings::default()` (ripristinato a `false` da `reset()`, preservando retrocompatibilità con tutti i `settings.json` esistenti).

---

### Motore di Verifica Conformità e Pipeline Job

#### [MODIFY] [mod.rs](file:///Users/alberto/jbj/src-tauri/src/pdf/mod.rs)

- Esportare il nuovo modulo `pub mod conform;`.

#### [NEW] [conform.rs](file:///Users/alberto/jbj/src-tauri/src/pdf/conform.rs)

- Nuovo modulo autocontenuto che implementa la verifica indipendente pagina per pagina:
    ```rust
    pub enum ConformanceFailureKind {
        /// Testi, balloon, clipping o grafica non-bitmap spostati/alterati.
        Overlay,
        /// Immagine ricampionata fuori registro, ruotata/specchiata male o invertita.
        Image,
    }

    pub struct ConformanceFailure {
        pub page: u32,
        pub kind: ConformanceFailureKind,
        pub detail: String,
        /// Tripletta opzionale (orig, out, diff) per salvataggio diagnostico in Debug.
        pub debug_images: Option<(GrayDebugImage, GrayDebugImage, GrayDebugImage)>,
    }

    pub fn verify_modified_pages(
        orig_doc: &lopdf::Document,
        out_doc: &lopdf::Document,
        plan: &ConformancePlan,
        settings: &Settings,
        cancel: &AtomicBool,
        progress: &(dyn Fn(usize, usize) + Sync),
    ) -> Result<usize, ConformanceError>;
    ```
