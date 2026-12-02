# Controlli di sicurezza dell’uscita — come funzionano oggi

Documento di riferimento tecnico (versione 0.2.43). Descrive i controlli che JBJ esegue prima di consegnare il PDF elaborato: quelli **sempre attivi** e la **Verifica di conformità** opzionale. Per l’operatore la spiegazione è in `GUIDA_UTENTE.md`; la storia delle decisioni è in `PORTING.md`.

Regola generale: **fail-fast**. Se un controllo non passa, JBJ non scrive nessun PDF (il file temporaneo viene cancellato) e indica la pagina e il motivo; i dettagli vanno in `jbj.log`. Le uniche eccezioni sono le pagine che JBJ lascia **intatte al byte** di proposito (vedi sotto): non bloccano il libro, vengono segnalate e i controlli verificano che restino identiche.

## Ordine delle fasi

```mermaid
flowchart TD
    A["Lettura e scansione"] --> B["Ricampionamento immagini (G4 verificato)"]
    B --> C["Riscrittura pagine, potatura oggetti"]
    C --> D["Autocontrollo prima del salvataggio"]
    D --> E{"Verifica di conformità attiva?"}
    E -- "Sì" --> F["Verifica a blocchi di 8 pagine (hayro, 144 dpi)"]
    E -- "No (predefinito)" --> P["Controllo di presenza (hayro, 72 dpi)"]
    F --> G["Scrittura del file temporaneo &lt;uscita&gt;.jbjtmp, fsync"]
    P --> G
    G --> H["Controllo strutturale: rilettura dal disco"]
    H --> I["Rinomina al nome definitivo"]
```

## Pagine lasciate intatte al byte

La scansione lascia una pagina com’è, invece di elaborarla o di fermare il libro, in due casi:

- **Formato 1 bit non supportato** sulla pagina (per esempio JBIG2, 1 bit a più componenti): `ScanResult::untouched_pages`.
- **Contenuto illeggibile**: sintassi anomala nel flusso dei contenuti, filtro sconosciuto o guasto (anche su un’immagine in linea di cui non si trova la fine), nella pagina o in un modulo / pattern che disegna: `ScanResult::unreadable_pages`. Tutto ciò che le risorse della pagina possono raggiungere (immagini, moduli, pattern, anche ereditati o annidati) viene protetto, perché la parte non letta potrebbe disegnarlo: se è condiviso con una pagina leggibile, quella usa una copia elaborata.

Restano invece bloccanti le **immagini danneggiate o troncate**, comprese le maschere `/Mask` che seguono l’inchiostro dell’immagine (`extract::mask_follows_ink` distingue «segue l’immagine», «indipendente» ed errore): JBJ non può garantire il risultato di un’immagine che non riesce a leggere. Una voce di `/Filter` che non è un nome resta al suo posto come filtro sconosciuto (`extract::UNREADABLE_FILTER`): l’immagine è lasciata com’è, mai letta come se non fosse compressa.

## Controlli sempre attivi

### 1. Round trip CCITT G4
Ogni immagine codificata in G4 (`imaging/g4.rs`) viene decodificata di nuovo con il crate `fax`, indipendente dal codificatore, e confrontata pixel per pixel. Se non coincide, l’immagine viene salvata in Flate e la cosa va nel log. Il G4 si ferma appena supera la dimensione del Flate.

### 2. Autocontrollo prima del salvataggio (`job.rs`, `verify_document_before_save`)
Sul documento in memoria, dopo la riscrittura:
- stesso numero di pagine;
- le pagine intatte hanno lo stesso contenuto decodificato e le stesse voci `/Contents` e `/Resources` (le pagine illeggibili non vengono analizzate, solo confrontate);
- in tutte le altre pagine, ogni `Do` e ogni pattern usato in un `scn`/`SCN` si risolve in un oggetto esistente, anche dentro moduli e pattern.

### 3. Controllo strutturale del file scritto (`pdf/audit.rs`)
Il file temporaneo viene riletto **dal disco**: con lopdf e con lo stesso scanner che registra ogni disegno di immagine (`scan::DrawRecord`). Poi viene confrontato, disegno per disegno e pagina per pagina, con l’originale. Il confronto usa **soltanto le impostazioni**, non il piano della riscrittura:
- stesso riquadro nello spazio pagina (tolleranza: un pixel macchina, più ampia per i disegni ruotati);
- immagini ricampionate esattamente ai DPI della stampante su entrambi gli assi della pagina (stessa regola della scansione: 3 decimali, 0,01 dpi);
- immagini sparite solo se sono strisce fuori dal formato di taglio e l’opzione è attiva;
- campioni uguali, salvo quando un’impostazione li riscrive: ricampionamento, retino, separazione dei grigi, DeviceGray su grigi CalGray / ICC a 1 canale;
- stesso spazio colore (DeviceGray solo se richiesto, mai sulle tinte piatte, e su una tavolozza a 1 bit solo se il suo colore più chiaro era bianco carta); tavolozze Indexed cambiate solo sul nero puro;
- stessa polarità del nero per immagini a 1 campione e maschere;
- colori di riempimento delle maschere invariati; cambia solo il nero stampato nero (K 100 % senza C, M, Y; grigio 0; RGB 0 0 0; `Black` al 100 %), e solo al valore K o in DeviceGray; sovrastampa invariata;
- maschere di trasparenza non perse né aggiunte, e della nuova dimensione quando seguono l’immagine;
- bit per pixel dichiarati coerenti con i campioni;
- **stesse pagine illeggibili** dell’originale: nessuna pagina diventa illeggibile per colpa della riscrittura.

Il controllo è rapido (legge la struttura, non i pixel). Se fallisce: errore `structure`, file temporaneo cancellato.

### 4. Controllo di presenza (con la Verifica di conformità spenta)
Non è un controllo di qualità: verifica che ogni immagine ricampionata sia **nel PDF, al suo posto, leggibile e visibile** (`conform::verify_presence_report`, stesso motore della verifica: originale indicizzato, blocchi di 8 pagine, `orig_nb` / `orig_exp` / `out_nb` / `out`). Solo le pagine con immagini ricampionate, rese a **72 dpi** (`PRESENCE_SCALE`). Per ogni disegno sostituito, sul suo riquadro, su pixel da 72 dpi (celle più grandi oltre 512 pixel di lato):
- **cambiamento** che l’immagine porta alla pagina: originale atteso − pagina senza l’immagine, uscita − pagina senza l’immagine, con segno (positivo dove stampa, negativo dove un’immagine opaca o una maschera bianca schiarisce ciò che ha sotto). La **visibilità** è la media del valore assoluto;
- **disegni sovrapposti**: un disegno che si sovrappone a un altro ricampionato della stessa pagina si confronta con la pagina senza **quella sola** immagine (documenti in più per blocco, solo per questi casi; il lavoro marca ogni nuova immagine con l’originale che sostituisce, `ConformancePlan::out_xobjects_of`). Con la pagina senza tutte le immagini, un segno sottile sopra una trama poteva sparire senza allarme (provato);
- l’originale **non mostra niente** (visibilità sotto **0,02**): nulla da giudicare; se l’uscita invece mostra qualcosa (oltre **0,05**) il disegno è **non verificabile**: un’immagine bianca uscita stampata e un originale che hayro non sa disegnare (risorse ereditate che non segue) sono indistinguibili dai render. Non ferma il lavoro: la pagina va nel riepilogo, in arancione, da controllare a vista;
- **sparita, coperta o vuota**: visibilità dell’uscita sotto metà del minimo che le impostazioni del nero possono lasciare (K, DeviceGray, retino);
- **zone** (fino a 4×4, almeno 8 celle di lato): ogni zona con abbastanza visibilità d’origine deve conservarne almeno il **25 %** del minimo consentito (`PRESENCE_ZONE_KEEP`). Vale anche per il tratto troppo fine o i retini troppo uniformi per avere una forma a 72 dpi;
- **immagine uniforme a 72 dpi**: solo la visibilità (non oltre 1,5 volte il massimo consentito);
- **poco contrasto rimasto**: se l’uscita ha visibilità sotto **0,04** e meno di un quarto di quella dell’originale (K 10 % con il retino lascia pochi livelli di grigio a 72 dpi), la forma non si confronta: valgono i controlli di visibilità;
- **forma** (con il retino i valori sono saturati alla copertura: sopra di essa tutto è nero pieno, perché il retino schiarisce i pieni ma non i bordi dei bianchi sottili e a 72 dpi può invertire il chiaroscuro): **correlazione** (NCC) almeno **0,5** (`PRESENCE_NCC_MIN`), negativa = invertita; l’uscita si adatta all’originale come `k·orig + b`; le celle **interne** (lei e le sue 8 vicine chiaramente inchiostrate) che perdono più di metà del contrasto atteso sono perse, da **16 celle** e dal **5 %** delle interne. (Un confronto per zona sul contrasto è stato tolto: con K basso un’immagine opaca su un fondo grigio inverte legittimamente il chiaroscuro rispetto al fondo; i pezzi mancanti li vedono le zone di visibilità.)

Se fallisce: errore `presence` (pagina e misure nel log; con Debug `Page_<n>_presenza_{orig,out,diff}.tif`). Il motore non riesce a girare: `presenceInternal`. I thread di rendering (fino a 4) restano entro metà del budget del motore: hayro decodifica ogni bitmap a piena risoluzione qualunque sia la scala.

**Costi misurati** (MacBook 16 GB): SPY×FAMILY 3 a 812,8 dpi, 181 pagine: **2,6 s**; HOMUNCULUS 8 a 1200 dpi, 218 pagine tutte ricampionate: **11,1 s** su 40 s (senza: 30 s), picco di memoria **2,97 GB** (senza: 1,76 GB). Per pagina: 60–80 ms per rendere un originale, 20–280 ms per l’uscita (1625,6 dpi).

Sul **corpus reale** (10 libri, a 1200 dpi, a 812,8 dpi con retino + K 85 % + DeviceGray, e a 1200 dpi con retino 50 % + K 10 %): **30/30** esecuzioni passano, nessuna pagina non verificabile, correlazione più bassa **0,968**.

**Difetto vero trovato**: con K 10 % il frontespizio di GK60 (palette sopra una separazione `Black` con alternativo a soglia `t ≤ 0,5 → niente`) spariva dal PDF, anche nel rendering di macOS; con K 50 % restava pieno. Da allora la tinta di una separazione `Black` si cambia solo se il suo alternativo segue la tinta (`conform::separation_black_follows_tint`, provato con hayro su cinque tinte contro `0 0 0 t k` e `1−t g`); altrimenti `color::Space::SepBlackStep`: resta nero per il retino e DeviceGray, il valore K non si applica.

**Limite**: un’immagine che a 72 dpi è indistinguibile da ciò che ha sotto (retino chiaro uniforme su una tinta dello stesso tono) non si giudica; se manca del tutto la ferma il controllo strutturale.

Prove: `tests/presence.rs` (verifica spenta). Rifiutati: disegno mancante, coperto da un riquadro, pixel bianchi, invertiti, capovolti, toppa del 50 %, metà inferiore bianca, disegno spostato di 30 pt; retino uniforme mancante o vuoto; maschera bianca su nero resa trasparente; tratto fine (fitto e rado) con toppa o metà bianca; immagine quasi tutta nera con toppa o metà bianca; segno sottile sopra una trama, ricampionati tutti e due, reso trasparente. Non verificabile: immagine bianca uscita stampata. Passano: Copydot, Mitchell, 1625,6 dpi, retino 50 % + K 10 % + DeviceGray, K 99 %, nero opaco su tinta a K 10 % (anche con DeviceGray), immagine quasi nera con retino 50 %.

## Verifica di conformità (opzionale)

Impostazione `conformanceCheck`, **disattiva di default**. Quando è disattiva non aggiunge tempo. Quando è attiva, prima del salvataggio ogni pagina modificata viene resa con **hayro** (rasterizzatore PDF in Rust puro, indipendente dal codice che ha scritto le pagine; applica i profili ICC con moxcms) dall’originale e dal documento elaborato, e i rendering vengono confrontati. Sono verificate anche le pagine cambiate solo nel colore del nero (Inchiostro K, DeviceGray) e quelle con rimozioni dentro moduli condivisi. Le pagine intatte non vengono verificate.

### Documenti confrontati
Per ogni pagina servono quattro rendering, cinque con le rimozioni:

| Documento | Contenuto |
|---|---|
| `orig_nb` / `out_nb` | originale ed elaborato con le bitmap toccate sostituite da una maschera 1×1 trasparente |
| `orig_exp` | l’originale **atteso**: l’originale con le rimozioni volute applicate (i moduli divisi dal lavoro vengono copiati per quell’uso) |
| `out` | il documento elaborato |
| `orig_true` | l’originale com’è, solo sulle pagine con rimozioni (controllo 3) |

### L’originale senza ricaricarlo
Quando il lavoro apre il PDF, con la verifica attiva, `OriginalIndex::build` (`pdf/original.rs`) tiene uno **scheletro** dell’originale: tutti gli oggetti, con gli stream svuotati, e la posizione dei byte di ogni stream nel file. La posizione viene da lopdf oppure si ricava dall’offset nella tabella xref, e ogni intervallo viene confrontato byte per byte con ciò che lopdf ha letto. Durante la verifica ogni blocco copia dallo scheletro i suoi oggetti e rilegge dal disco solo i propri stream. Se l’indice non si può costruire (file cifrato, posizioni non verificabili), l’originale viene ricaricato per intero come prima, e il motivo va nel log. Il file resta aperto dall’indicizzazione: se viene sostituito sul disco con lo stesso nome, si leggono comunque i byte indicizzati; se viene riscritto al suo posto (lunghezza o data di modifica diverse), la rilettura fallisce e il lavoro si ferma: non viene mai confrontato con byte diversi da quelli caricati.

### A blocchi di 8 pagine
Le pagine vengono verificate in blocchi di 8 (`VERIFY_BLOCK_PAGES`). Per ogni blocco `page_subset` copia solo gli oggetti raggiungibili da quelle pagine (le altre restano come segnaposto vuoti: numeri di pagina e di oggetto invariati; del catalogo restano `/Pages` e `/OCProperties`). I documenti del blocco vengono costruiti, resi in parallelo (fino a 4 thread, 2 per pagine molto grandi) e liberati prima del blocco successivo. Il primo errore ferma i blocchi seguenti.

### I controlli
I rendering sono a **144 dpi** (scala ridotta per pagine oltre 40 megapixel).

**1A — Livelli non bitmap.** `orig_nb` e `out_nb` devono essere **identici byte per byte**: testi, balloon, filetti, tracciati di ritaglio, font, immagini a colori.

**1B — Bitmap su carta e su grafica scura** (sui rendering completi):
- una bitmap non deve scurire la carta bianca dell’originale atteso (balloon coperto, bitmap che esce dal suo ritaglio). I pixel sospetti vengono raggruppati in riquadri e resi di nuovo a **1200 dpi senza interpolazione**: fallisce solo l’inchiostro vero, da **16 pixel macchina** in su, con un margine di 2 pixel macchina per il bordo ricampionato;
- la grafica scura lontana dalle bitmap non deve cambiare (testo coperto o spostato).

**2A — Posizione e dimensione.** Il centro del nuovo disegno deve coincidere con l’originale entro **0,20 pt**; la dimensione entro un pixel della stampante + 0,15 pt (0,75 pt per i disegni non ortogonali).

**2B — L’immagine nella sua pagina.** I rendering vengono ridotti con media delle aree a circa **72 dpi** sul riquadro della bitmap (64–512 celle sul lato lungo), così retino e ricampionamento si mediano. Poi:
- **correlazione** (NCC) dell’inchiostro che la bitmap aggiunge alla pagina: almeno **0,95**, oppure **0,85** con impostazioni forti (retino, black lift > 0,05, riduzione oltre 2,5×). Negativa = polarità invertita. Sparita o uniforme quando il contrasto crolla oltre ciò che le impostazioni del nero consentono;
- **spostamento a celle intere**: se un offset fino a 3 celle correla meglio di 0,02, il disegno è altrove;
- **inchiostro complessivo** dentro la banda permessa dalle impostazioni (retino, K, DeviceGray, black lift), con tolleranza **0,04**;
- **zone** 8×8: una zona oltre **0,15**, o due vicine oltre **0,10**, fallisce;
- **macchie locali**: celle dell’inchiostro **assoluto** della pagina fuori banda di oltre **0,05**, dopo una media 3×3 (`PATCH_SMOOTH` = 1), collegate in una macchia più grande di **2 mm²**;
- **celle sparite o comparse**: da 16 celle, o dallo 0,5 % delle celle, fallisce;
- **colore**: una maschera colorata su fondo neutro deve restare colorata (non stampata in nero).

**Controllo 3 — Rimozioni fuori taglio.** Sulle pagine con rimozioni, l’originale com’è e l’originale atteso devono essere uguali dentro il formato di taglio ridotto di **1,5 pt**: 16 pixel che differiscono di oltre 48 livelli falliscono. Dalla 0.2.38 si tolgono solo le immagini interamente fuori dal taglio (tolleranza 1,5 pt), quindi il controllo è una rete di sicurezza: una rimozione non deve mai portarsi via inchiostro stampato.

**1B inverso — Inchiostro diventato carta** (dopo 2B, così i guasti d’immagine restano classificati come tali): un nero pieno dell’atteso (vicinato 5×5 a luminanza ≤ 100) che diventa carta (≥ 245) viene guardato di nuovo a 1200 dpi. Fallisce da 16 pixel macchina di carta dentro il nero, oltre ai fori che il retino consente (+25 % dell’area piena).

### Taratura
Le soglie sono tarate su casi reali, non scelte a priori:
- **Corpus etichettato** (`tests/real_corpus.rs`, 10 libri manga reali, pagine significative più le pagine che avevano dato falsi allarmi): **70/70** esecuzioni legittime passano (stampanti 1200 / 812,8 / 1625,6 dpi, Copydot e Mitchell, retino, K 85 %, DeviceGray, retino 50 %); **128/130** guasti iniettati (inversione, capovolgimento, bianco, spostamenti del contenuto e del disegno, coperture del 10–30 %, disegno mancante) vengono rifiutati. I due che passano sono un limite noto (sotto). Correlazione legittima minima: 0,926 (retino 50 %).
- **Libri interi**: 10 libri a 1200 dpi e con retino + K 85 % + DeviceGray, tutte le pagine verificate senza falsi allarmi; macchia legittima massima 0,7 mm².
- La verifica ha trovato **difetti veri** che gli altri controlli non vedevano: maschere bianche bucate dal retino (nero che riaffiora nei balloon) e la striscia bianca di Copydot sul bordo destro.

### Limiti noti
- Immagine disegnata al **15 % di opacità**: ogni cambiamento resta sotto la tolleranza delle celle (coperture del 10 % e spostamenti di 0,5 mm non visti).
- Spostamenti del disegno di **0,15 pt** (meno di 0,1 mm) non vengono visti; spostamenti del contenuto di 4 px visti in 5 pagine su 13, coperture del 3 % in 9 su 13.
- Con un retino a copertura **≤ 25 %** l’1B inverso si spegne da sé (i fori consentiti coprono tutta l’area): un’immagine sparita la vede solo 2B.
- **Memoria**: la verifica aggiunge al lavoro circa 1 GB su un libro di 218 pagine (HOMUNCULUS 8: 1,7 GB senza verifica, 2,8–3,1 GB con). Lo usano soprattutto il rendering (hayro decodifica ogni bitmap a piena risoluzione: circa 150 MB per thread, fino a 4 thread) e i documenti del blocco; una parte è memoria che l’allocatore non restituisce subito. L’originale non viene più ricaricato.
- I profili ICC che moxcms rifiuta vengono resi da hayro come il loro `/Alternate` o come DeviceGray; JBJ applica una curva ICC solo a profili di grigio validi (firma `acsp`, versione 2–4).

## Diagnostica
- `jbj.log`: per ogni lavoro con verifica, la correlazione più bassa, la zona peggiore e la macchia più grande (con intensità media e di picco); in caso di errore, la pagina, il tipo (`conformanceOverlay`, `conformanceImage`, `conformanceRemoval`) e le metriche.
- Con **Debug**: nella cartella `<uscita>_jbj_debug/`, `Page_<n>_conformita_orig.tif`, `_out.tif` e `_diff.tif` della pagina che non passa.

## Strumenti di prova
- `tests/conformance.rs`: casi sintetici di ogni controllo, compresa la verifica su tre blocchi.
- `tests/structural_audit.rs`: il controllo strutturale, regola per regola.
- `tests/real_corpus.rs` (ignorato di default, `JBJ_CORPUS`): il corpus etichettato e il suo report `target/real_corpus_report.tsv`.
- `examples/`: `process` (lavoro da riga di comando), `draws`, `dump_page`, `dump_forms`, `stencil_fills`, `gray_stats`, `extract`.
