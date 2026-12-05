# Guida utente di JBJ

JBJ è un’applicazione desktop per prestampa e tipografia digitale che prepara i PDF pronti per la stampa ottimizzando le immagini al tratto (bitmap a 1 bit, e facoltativamente i grigi al tratto a 8 bit).

Per ogni PDF aperto, JBJ analizza pagine, moduli XObject e trasformazioni grafiche, individua le immagini che non corrispondono esattamente ai DPI della macchina da stampa selezionata, le ricampiona alla risoluzione nativa della stampante con algoritmi dedicati a tratto e retini (manga/fumetti e grafica al tratto), rimuove le immagini fuori dal formato di taglio, può alleggerire le campiture di nero pieno e convertire i neri in `DeviceGray`, quindi riscrive il PDF salvando un nuovo file (`Processed_<nome originale>.pdf`) senza mai sovrascrivere l’originale.

---

## Indice

- [Primi passi](#primi-passi)
   - [Cosa fa JBJ e cosa non fa](#cosa-fa-jbj-e-cosa-non-fa)
   - [Il primo lavoro in 6 passi](#il-primo-lavoro-in-6-passi)
1. [Panoramica dell’interfaccia e flusso di lavoro](#1-panoramica-dellinterfaccia-e-flusso-di-lavoro)
2. [Tabella riassuntiva di tutte le impostazioni](#2-tabella-riassuntiva-di-tutte-le-impostazioni)
3. [Spiegazione dettagliata di ogni impostazione](#3-spiegazione-dettagliata-di-ogni-impostazione)
   - [Stampante](#31-stampante)
   - [Ricampionamento](#32-ricampionamento)
   - [Neri pieni e spazio colore](#33-neri-pieni-e-spazio-colore)
   - [Pagina](#34-pagina)
   - [Impostazioni Generali](#35-impostazioni-generali)
   - [Impostazioni Avanzate](#36-impostazioni-avanzate)
   - [Conformità](#37-conformità)
   - [Licenza](#38-licenza)
4. [Barra dei menu e scorciatoie da tastiera](#4-barra-dei-menu-e-scorciatoie-da-tastiera)
5. [Formati supportati, limiti noti e file di configurazione](#5-formati-supportati-limiti-noti-e-file-di-configurazione)
6. [Messaggi di errore e risoluzione dei problemi](#6-messaggi-di-errore-e-risoluzione-dei-problemi)
7. [Consigli finali](#7-consigli-finali)
8. [Hot Folder](#8-hot-folder)
   - [Che cosa sono gli Hot Folder](#81-che-cosa-sono-gli-hot-folder)
   - [Le cartelle IN, OUT, DONE, WARNING ed ERROR](#82-le-cartelle-in-out-done-warning-ed-error)
   - [Una coda sola, un PDF alla volta](#83-una-coda-sola-un-pdf-alla-volta)
   - [La finestra degli Hot Folder](#84-la-finestra-degli-hot-folder)
   - [Le opzioni di un Hot Folder](#85-le-opzioni-di-un-hot-folder)
   - [Chiudere la finestra e uscire da JBJ](#86-chiudere-la-finestra-e-uscire-da-jbj)
   - [Dischi di rete](#87-dischi-di-rete)
   - [Consigli pratici](#88-consigli-pratici)
9. [Licenze del software di terze parti](#9-licenze-del-software-di-terze-parti)

---

## Primi passi

### Cosa fa JBJ e cosa non fa

JBJ fa **una cosa sola**: porta le immagini al tratto del PDF alla risoluzione esatta della tua macchina da stampa e, se lo chiedi, alleggerisce i neri pieni o li converte in `DeviceGray`. Il resto del PDF (testi, vettoriali, immagini a colori, impaginazione) resta com’era.

> **JBJ non è un preflight.** JBJ **non controlla che il PDF in entrata sia corretto**: non verifica font, colori e profili, abbondanze e formato, risoluzione delle immagini a colori, sovrastampe, trasparenze, conformità PDF/X, né che il contenuto sia quello che il cliente voleva. JBJ dà per scontato che il PDF **sia già stato controllato** con un software di preflight, oppure che **lo sarà subito dopo** l’elaborazione con un software apposito, prima di andare in macchina. Un errore già presente nel PDF in entrata resta anche nel PDF elaborato.

Anche i controlli di JBJ riguardano **solo il suo lavoro**, non la correttezza del PDF:

- la **Verifica conformità** e il controllo di presenza confrontano le pagine elaborate con l’originale per accertare che JBJ non abbia rovinato nulla: non giudicano l’originale;
- gli avvisi sulle pagine lasciate intatte (formati non supportati, contenuto illeggibile) dicono dove JBJ **non** è intervenuto: quelle pagine vanno controllate come qualsiasi altra.

Il flusso consigliato è quindi: **preflight → JBJ → prova di stampa → tiratura**. Come prevede anche il contratto di licenza, prima di andare in macchina controlla sempre il PDF elaborato (per esempio con una prova di stampa) e conserva l’originale.

### Il primo lavoro in 6 passi

1. **Accetta il contratto e installa la licenza.** Al primo avvio JBJ mostra il contratto di licenza. Poi installa il file `.jbjlic` che hai ricevuto: trascinalo sulla finestra di JBJ, oppure usa **Impostazioni › Licenza › Installa licenza…** (dettagli in [Licenza](#38-licenza)).
2. **Scegli la stampante.** In alto nella barra laterale scegli la macchina su cui stamperai. La sua risoluzione deve essere quella **nativa** della macchina: se la tua non c’è, aggiungila in **Impostazioni › Stampanti** (vedi [Stampante](#31-stampante)).
3. **Lascia le altre impostazioni come sono.** Per il primo lavoro i valori predefiniti vanno bene: ricampionamento *JBJ area coverage*, nessun intervento sui neri.
4. **Apri il PDF.** Trascinalo sulla finestra, oppure premi **Apri PDF** (`⌘O` / `Ctrl+O`). JBJ lo analizza senza modificarlo e mostra nella scheda **Cosa farà JBJ** quante immagini ricampionerà.
5. **Premi Avvia** (`⌘R` / `Ctrl+R`). JBJ salva un nuovo file `Processed_<nome>.pdf` nella stessa cartella dell’originale, che **non viene mai modificato**.
6. **Controlla il risultato.** Leggi il riepilogo finale: le eventuali pagine in arancione vanno guardate a vista. Poi fai il preflight, se non l’hai fatto prima, e una prova di stampa prima della tiratura.

Per saperne di più: [Flusso di lavoro in 5 passi](#flusso-di-lavoro-in-5-passi), [Hot Folder](#8-hot-folder) per i PDF che arrivano di continuo, [Messaggi di errore](#6-messaggi-di-errore-e-risoluzione-dei-problemi) se qualcosa non va.

---

## 1. Panoramica dell’interfaccia e flusso di lavoro

### Avvio, versione e copyright

All’apertura JBJ mostra per un paio di secondi una **maschera di avvio** con il logo (la griglia di punti rossi che crescono fino al pieno, accanto alla scritta JBJ: lo stesso segno dell’icona dell’app nel Dock, nella barra delle applicazioni e, con le Hot Folder attive, nella barra dei menu), la versione installata, la scritta *Avvio in corso…* e il copyright (© 2026 Alberto Galloni). La maschera si chiude da sola appena la finestra principale è pronta.

#### Contratto di licenza

JBJ è concesso in licenza d’uso. **Al primo avvio**, dopo la maschera, compare la finestra **Contratto di licenza** con il testo completo, in italiano o in inglese (scegli la lingua in alto a destra; in caso di differenze vale il testo italiano). Per usare JBJ:

1. leggi il contratto;
2. spunta **Ho letto il contratto di licenza e lo accetto**;
3. spunta **Approvo specificamente le clausole 3, 4, 5, 10, 11, 12 e 13** (è l’approvazione separata richiesta dagli articoli 1341 e 1342 del Codice civile per le clausole su durata, pagamento, limitazioni, garanzia, responsabilità, risoluzione e foro);
4. fai clic su **Accetto**: si apre la finestra principale.

Con **Rifiuto**, o chiudendo la finestra, JBJ si chiude. Finché il contratto non è accettato JBJ **non elabora nulla**: nessun lavoro manuale e nessun Hot Folder. L’accettazione viene ricordata su quel computer e la finestra non ricompare più, a meno che una nuova versione di JBJ porti un contratto aggiornato: in quel caso JBJ chiede di accettare il nuovo testo. Il ripristino dei valori predefiniti non cancella l’accettazione.

Il contratto si rilegge in qualunque momento dal menu **Aiuto › Contratto di licenza…** o da **Impostazioni › Generali › Informazioni**; in fondo alla finestra trovi la data in cui è stato accettato.

Accettato il contratto, per elaborare i PDF serve anche una **licenza valida** intestata alla tua azienda: vedi [Licenza](#38-licenza).

La **versione** di JBJ si ritrova in qualunque momento:

- in **Impostazioni › Generali**, alla riga **Informazioni**, insieme al copyright;
- su macOS nel menu **JBJ › Informazioni su JBJ**;
- in alto nella finestra della guida.

Indica sempre la versione quando chiedi assistenza.

### Finestra principale

La finestra di JBJ è divisa in due aree:

- **Barra laterale sinistra (impostazioni rapide)**: mantiene sempre visibili le opzioni più usate (*Stampante*, *Ricampionamento*, *Neri pieni*, *Pagina e verifica*). Per occupare meno spazio, *Copertura* e *Valore K* stanno sulla stessa riga del loro interruttore, e la spiegazione di ogni opzione compare passando il puntatore sulla riga. Tutte le modifiche nella barra laterale e nella finestra Impostazioni vengono salvate automaticamente su disco appena cambiate. In fondo si trova il collegamento **Impostazioni (`⌘,` su macOS / `Ctrl+,` su Windows e Linux)** per i parametri di dettaglio.
- **Area di lavoro destra**:
  - **Barra degli strumenti in alto**: mostra il nome del file aperto e lo stato corrente (*Nessun PDF aperto*, *Analisi in corso*, *Pronto*, *Elaborazione in corso*, *Interruzione in corso…*, *Completato*, *Interrotto*, *Non riuscito*), insieme ai pulsanti:
    - **Apri PDF** (icona cartella): apre la finestra di selezione file.
    - **Mostra il PDF elaborato nel Finder** *(Mostra il PDF elaborato nella cartella su Windows e Linux)* (icona lente): si attiva a fine lavoro per aprire la cartella contenente il PDF salvato.
    - **Guida di JBJ** (icona punto interrogativo): apre questa guida.
    - **Interrompi**: ferma l’elaborazione in corso.
    - **Avvia**: esegue il lavoro sul PDF analizzato.
  - **Riquadro del documento**: mostra miniatura a retino, nome del PDF, numero di pagine, dimensione su disco, conteggio delle immagini totali e delle immagini al tratto, oltre al percorso di destinazione (**Salva in …**) con il pulsante **Cambia…** per scegliere un percorso o un nome specifico per quel file.
  - **Barra di avanzamento**: mostra la fase attiva, la percentuale complessiva, il contatore `Immagine n di N` durante il ricampionamento (o `Pagina n di N` durante l’eventuale verifica di conformità) e la stima del tempo residuo.
  - **Elenco delle fasi** *(5 fasi per impostazione predefinita; 6 con Verifica conformità attiva)*:
    1. **Lettura del PDF** *(0–10 %)*
    2. **Ricerca immagini** *(10–20 %)*
    3. **Ricampionamento immagini** *(20–82 %)*
    4. **Riscrittura pagine** *(82–90 %)*
    5. **Verifica di conformità** *(opzionale, tra Riscrittura pagine e Salvataggio: compare ed è eseguita solo con «Verifica conformità» accesa, ridistribuendo le percentuali finali)*
    6. **Salvataggio** *(90–100 %; con «Verifica conformità» spenta comprende il controllo di presenza delle immagini ricampionate)*
  - **Scheda «Cosa farà JBJ»**: al termine dell’analisi mostra in anteprima il piano esatto delle operazioni senza scrivere nulla su disco:
    - *Immagini da ricampionare a … dpi*
    - *Immagini fuori dal formato di taglio da togliere*
    - *Immagini con solo la modifica del nero*
    - *Immagini con solo la conversione DeviceGray*
    - *Immagini al tratto già a posto*
    - Eventuali avvisi sulle pagine lasciate intatte al byte per formati 1-bit non supportati, sui formati grigi non supportati e sulle immagini in sovrastampa escluse da *Converti in DeviceGray*, oltre al pannello espandibile **Dettagli immagini** (tabella con le prime 400 immagini: Pag., Immagine, Pixel, Risoluzione, Diventa, Azione).

**Lavoro senza presidio:** per i PDF che arrivano di continuo JBJ può controllare una o più cartelle da solo (*Hot Folder*): copi il PDF in `IN` e trovi il risultato in `OUT`, `WARNING` o `ERROR`. È spiegato nel [capitolo 8](#8-hot-folder).

### Flusso di lavoro in 5 passi

1. **Apri il PDF**: clicca **Apri PDF**, usa `⌘O` / `Ctrl+O`, riapri uno degli ultimi file da **Archivio › Apri recenti**, oppure trascina (*drag & drop*) il file PDF direttamente sull’area di lavoro della finestra.
2. **Attendi l’analisi automatica**: JBJ esamina tutte le pagine e compila la scheda *Cosa farà JBJ*. In questa fase non viene scritto o modificato alcun file. Se cambi stampante o opzioni che influenzano la scansione (es. *Togli immagini fuori taglio*, *Grigi che sono tratto*, *Retino blue noise*, *Inchiostro K*, *Converti in DeviceGray*, *Ridimensiona immagini*), JBJ riesegue automaticamente l’analisi sul documento aperto.
3. **Verifica la destinazione**: controlla il percorso mostrato sotto *Salva in*. Premi **Cambia…** (oppure `⇧⌘S` / `Ctrl+Shift+S`) se vuoi salvare in un’altra cartella o con un altro nome.
4. **Premi Avvia** (`⌘R` / `Ctrl+R`): JBJ elabora le immagini in parallelo, aggiorna le pagine, esegue l’eventuale *Verifica di conformità* prima del salvataggio e salva il PDF finale. Se nella cartella c’è già un file con lo stesso nome (per esempio un `Processed_…pdf` di una lavorazione precedente), JBJ mostra una finestra con tre scelte: **Sostituisci**, **Mantieni entrambi** (il nuovo file prende un numero, per esempio `Processed_libro (2).pdf`) oppure **Annulla** (anche con `Esc`, per fermarsi prima di iniziare). Se hai scelto il nome con **Cambia…**, la conferma l’hai già data nella finestra di salvataggio.
   - **Durante l’elaborazione le impostazioni sono bloccate**: la barra laterale appare attenuata e la finestra **Impostazioni** mostra *Elaborazione in corso: le impostazioni si potranno cambiare al termine*. Il lavoro usa le opzioni che c’erano quando hai premuto **Avvia**, e il riepilogo finale corrisponde a quelle.
5. **Controlla il risultato**: a lavoro completato, JBJ indica quante immagini sono state ricampionate, tolte, schiarite, ricolorate o convertite in `DeviceGray`, eventuali immagini in sovrastampa lasciate nello spazio colore originale, la dimensione del file di uscita e il tempo impiegato; con *Verifica conformità* attiva, il riepilogo riporta anche **«N pagine verificate»** *(«1 pagina verificata» per una sola pagina)*, altrimenti **«immagini di N pagine controllate»** (il controllo di presenza, vedi sotto). Se alcune pagine sono state lasciate intatte (formato non supportato o contenuto illeggibile) o contengono un’immagine che il controllo di presenza non ha potuto verificare, il titolo della barra di avanzamento diventa **«Completato, con pagine da controllare»** e l’elenco di quelle pagine compare per primo, in arancione: il PDF è stato salvato, ma quelle pagine vanno controllate a vista (le pagine intatte sono rimaste alla risoluzione originale). Se una pagina contiene un’immagine a 1 bit in un formato non supportato (per esempio `JBIG2`), JBJ lascia **l’intera pagina intatta al byte** e lo segnala (*La pagina X contiene un formato 1-bit non supportato: verrà lasciata intatta al byte*) sia dopo l’analisi sia nel riepilogo finale; il resto del documento viene elaborato normalmente. Se il **contenuto di una pagina non si legge** (sintassi anomala, filtro sconosciuto anche in un’immagine in linea, flusso compresso guasto), JBJ lascia anche quella pagina **intatta al byte** e lo segnala (*Il contenuto della pagina X non si legge…*); il resto del libro viene elaborato. Se invece un’immagine da elaborare (o la sua maschera di trasparenza) risulta danneggiata o troncata, oppure se una pagina non supera la *Verifica di conformità* o il controllo di presenza, JBJ blocca subito l’elaborazione prima di salvare indicando il numero della pagina (e, per la conformità, il tipo di errore) senza scrivere alcun PDF. Clicca l’icona lente per mostrare il PDF elaborato nel file manager.

### Interruzione, fail-fast e protezione dell’originale

- **Interrompi (`⌘.` / `Ctrl+.`)**: arresta il lavoro prima che venga scritto il file di uscita, anche se premuto un istante dopo *Avvia* e anche durante l’analisi di una pagina molto complessa. Quando interrompi, nessun PDF parziale viene salvato.
- **Regola fail-fast**: in prestampa un PDF difettoso non deve mai arrivare in macchina con pagine saltate silenziosamente. Se anche una sola immagine è corrotta o troncata (anche se già alla risoluzione della stampante), JBJ blocca immediatamente l’analisi o l’elaborazione indicando il numero della pagina interessata e **non scrive alcun PDF di uscita**. Una pagina il cui **contenuto** non si legge (sintassi anomala, filtro sconosciuto, anche in un’immagine in linea, o flusso compresso guasto) non blocca invece il libro: JBJ la lascia **intatta al byte**, insieme a tutto ciò che le sue risorse possono disegnare (moduli, pattern e immagini condivisi con altre pagine compresi; le altre pagine ne usano una copia elaborata), e la elenca sia in *Cosa farà JBJ* sia nel riepilogo finale. Quella pagina esce identica all’originale: se era già difettosa, lo resta, e va controllata a parte. I controlli finali verificano che resti identica e che nessun’altra pagina diventi illeggibile. Allo stesso modo, con **Verifica conformità** attiva, se anche una sola pagina modificata non supera i controlli pre-salvataggio, JBJ si ferma prima di salvare indicando la pagina e il tipo di errore, senza scrivere alcun file di uscita. I dettagli tecnici vengono registrati nel diario (`jbj.log`).
- **Scrittura atomica e protezione dell’originale**: JBJ rifiuta sempre di sovrascrivere il PDF sorgente. Durante il salvataggio scrive prima su un file temporaneo accanto all’uscita, con `.jbjtmp` aggiunto al nome completo (per esempio `Processed_Libro.pdf.jbjtmp`), si assicura che sia davvero registrato sul disco e solo allora lo rinomina al nome definitivo: anche un’interruzione di corrente non lascia un PDF vuoto o a metà. Il file temporaneo viene cancellato in ogni caso di errore o interruzione; se JBJ viene chiuso o si blocca proprio durante il salvataggio, lo cancella al lancio successivo.
- **Controllo finale del file scritto (sempre attivo)**: prima di dare il nome definitivo, JBJ rilegge dal disco il file appena scritto e confronta ogni immagine con quella dell’originale, indipendentemente da *Verifica conformità*: stessa posizione e dimensione sulla pagina, immagini ricampionate esattamente ai DPI della stampante, nessuna immagine sparita (tranne le strisce fuori taglio con *Togli immagini fuori taglio*), stessa polarità del nero, colori delle maschere invariati (il nero cambia solo come chiedono *Inchiostro K* e *Converti in DeviceGray*, la sovrastampa resta com’era, le tinte piatte non cambiano mai). Se qualcosa non torna, JBJ cancella il file temporaneo e si ferma indicando la pagina, senza salvare nulla. Il controllo è rapido: rilegge la struttura del PDF, non i pixel.
- **Controllo di presenza delle immagini (sempre attivo quando *Verifica conformità* è spenta)**: prima di salvare, JBJ disegna a 72 dpi ogni pagina che contiene un’immagine ricampionata, nell’originale e nel nuovo PDF, e controlla che ogni immagine ricampionata ci sia davvero: **al suo posto, leggibile e visibile**. Si ferma, senza salvare, se un’immagine manca, è finita sotto qualcosa di opaco, è vuota o tutta nera, è invertita, è un’altra immagine o è spostata, oppure se una sua parte è sparita o coperta. Vede anche una maschera bianca (per esempio un balloon su un fondo nero) che sparisce, il tratto sottile che perde una zona e un’immagine sovrapposta a un’altra che sparisce. Se un’immagine che nell’originale non si vedeva affatto ora stampa qualcosa, JBJ non può capire se è un errore o se è l’originale a non lasciarsi disegnare dal controllo: salva il PDF e mette la pagina nell’elenco arancione **«immagine ricampionata non verificabile, controllala a vista»**. Non giudica la qualità del ricampionamento (quello è compito della *Verifica conformità*): le soglie sono lontane da ciò che fanno il ricampionamento, il *Retino blue noise*, l’*Inchiostro K* e *Converti in DeviceGray*. Costa pochi decimi di secondo per pagina (sui libri di prova, da 0,1 s per pochi ricampionamenti fino a circa 11 s su 218 pagine tutte ricampionate) e, mentre gira, usa memoria in più come la verifica di conformità (su un libro di 218 pagine circa 1 GB). Limite: un’immagine che a 72 dpi è indistinguibile da ciò che ha sotto (per esempio un retino chiaro uniforme su un fondo grigio dello stesso tono) non si può giudicare; se manca del tutto, la ferma comunque il controllo finale del file scritto.
- **Compressione verificata**: ogni immagine a 1 bit compressa in CCITT G4 viene subito decompressa con un decodificatore indipendente e confrontata pixel per pixel con l’originale; se non coincide, JBJ la salva in Flate (senza perdita) e lo annota nel registro.
- **Spazio su disco**: prima di iniziare JBJ controlla che nella cartella di destinazione ci sia almeno lo spazio occupato dal PDF originale (più un margine del 10 %), e con *Debug* attivo anche quello dei file di diagnostica, prima di ricampionare qualsiasi immagine; prima di salvare ricontrolla lo spazio esatto che servirà. Se manca, si ferma subito con un messaggio che indica quanto spazio serve e quanto è libero (in **MB** o **GB**), senza scrivere nulla.

---

## 2. Tabella riassuntiva di tutte le impostazioni

### Nella barra laterale

Le opzioni di uso quotidiano, sempre visibili a sinistra nella finestra principale.

| Impostazione | Dove si trova | Predefinito | Valori / Intervallo | Effetto principale |
| :--- | :--- | :--- | :--- | :--- |
| **Stampante** | Barra laterale / Menu / Impostazioni › Stampanti | `generale 1200 dpi` (`1200 × 1200 dpi`) | 50 – 5000 dpi (X e Y) | Risoluzione bersaglio per il ricampionamento e per i neri pieni |
| **Ridimensiona immagini** | Barra laterale › Ricampionamento | Attivo | Attivo / Disattivo | Ricampiona le immagini la cui risoluzione differisce dalla stampante |
| **Algoritmo** | Barra laterale e Impostazioni › Ricampionamento | `JBJ area coverage` | JBJ area coverage, Mitchell, Lanczos, Bicubico, B-Spline | Metodo di ricampionamento |
| **Dithering** | Barra laterale e Impostazioni › Ricampionamento | `Blue noise` | Blue noise, Decorr3 | Ritorno a 1 bit dopo il ricampionamento (con JBJ area coverage: solo per le immagini ruotate) |
| **Riduzione adattiva** | Barra laterale › Ricampionamento | Attivo | Attivo / Disattivo | Più anti-aliasing e schiarimento quando si riduce oltre 2× (non vale per JBJ area coverage) |
| **Retino blue noise** | Barra laterale e Impostazioni › Neri pieni | Disattivo | Attivo / Disattivo | Buca le campiture nere con un retino (macchine a toner) |
| **Copertura** | Barra laterale › Neri pieni (accanto a *Retino blue noise*) e Impostazioni › Neri pieni | `85 %` | `1 %` – `100 %` | Nero simulato dal retino (85 % ≈ 85K) |
| **Inchiostro K** | Barra laterale e Impostazioni › Neri pieni | Disattivo | Attivo / Disattivo | Riscrive il valore del nero pieno, senza buchi |
| **Valore K** | Barra laterale › Neri pieni (accanto a *Inchiostro K*) e Impostazioni › Neri pieni | `100 %` | `10 %` – `100 %` (passo `5 %`) | Valore del nero quando *Inchiostro K* è attivo (100K → 85K) |
| **Converti in DeviceGray** | Barra laterale › Neri pieni | Disattivo | Attivo / Disattivo | Fa riconoscere al RIP le immagini al tratto come solo nero |
| **Togli immagini fuori taglio** | Barra laterale › Pagina e verifica | Disattivo | Attivo / Disattivo | Rimuove immagini poste fuori dal formato di taglio (*TrimBox*) |
| **Grigi che sono tratto** | Barra laterale › Pagina e verifica | Disattivo | Attivo / Disattivo | Estrae il tratto nero (0–4) dai grigi a 8 bit e lo ricampiona a 1 bit |
| **Verifica conformità** | Barra laterale › Pagina e verifica e Impostazioni › Avanzate | Disattivo | Attivo / Disattivo | Controlla prima del salvataggio testi/balloon e registro delle immagini |

### Opzioni avanzate (solo nella finestra Impostazioni)

Non compaiono nella barra laterale: si aprono con **Impostazioni** (`⌘,` / `Ctrl+,`). Di solito non vanno toccate.

| Impostazione | Dove si trova | Predefinito | Valori / Intervallo | Effetto principale |
| :--- | :--- | :--- | :--- | :--- |
| **Anti-aliasing minimo** | Impostazioni › Ricampionamento | `1,0` | `1,0` – `3,0` (passo `0,05`) | Allarga il filtro di ricampionamento su tutta l’immagine sopra `1,0` (non vale per JBJ area coverage) |
| **Anti-aliasing massimo** | Impostazioni › Ricampionamento | `1,1` | `1,0` – `3,0` (≥ minimo) | Regola la sfocatura aggiuntiva nelle zone a rischio moiré (non vale per JBJ area coverage) |
| **Black lift** | Impostazioni › Ricampionamento | `0` | `0` – `1` (passo `0,01`) | Schiarisce l’immagine ricampionata partendo dai bordi del nero (non vale per JBJ area coverage) |
| **Pixel di bordo da mantenere** | Impostazioni › Neri pieni | `3` pixel | `0` – `100` pixel | Margine pieno lasciato dal retino blue noise attorno a contorni e testi |
| **Area minima del nero pieno** | Impostazioni › Neri pieni | `1200` pixel | `0` – `10 000 000` pixel | Dimensione minima di una campitura da bucare con il retino |
| **Soglia del nero pieno** | Impostazioni › Neri pieni | `20` | `0` – `255` | Soglia per considerare pieno un pixel nero (lasciare `20`) |
| **JBIG2** | Impostazioni › Avanzate | Disattivo | Attivo / Disattivo | Elabora anche le immagini `JBIG2` compresse senza perdita (altrimenti la loro pagina resta intatta) |

### Preferenze dell’app

| Impostazione | Dove si trova | Predefinito | Valori / Intervallo | Effetto principale |
| :--- | :--- | :--- | :--- | :--- |
| **Aspetto** | Impostazioni › Generali | Automatico (sola lettura) | Segue il sistema | Tema chiaro o scuro sincronizzato col sistema operativo |
| **Lingua** | Impostazioni › Generali | `Come il sistema` | Sistema, Italiano, English | Lingua dell’interfaccia, della finestra Impostazioni e dei menu |
| **Cartella del PDF elaborato** | Impostazioni › Generali | `Stessa cartella dell’originale` | Stessa cartella / Chiedi ogni volta | Dove salvare il file di uscita per impostazione predefinita |
| **Nome del file** | Impostazioni › Generali | `Processed_` | Testo (+ nome originale) | Prefisso aggiunto al nome del PDF elaborato |
| **Debug** | Impostazioni › Avanzate | Disattivo | Attivo / Disattivo | Conserva TIFF temporanei, mappe di rischio e log dettagliato |

---

## 3. Spiegazione dettagliata di ogni impostazione

### 3.1 Stampante

- **Dove si trova**:
  - Menu a discesa in alto nella barra laterale sinistra: ogni stampante è indicata con la sua risoluzione (per esempio *HP Indigo 7K/12K/15K/100K · 812,8 dpi*, oppure *Xerox Nuvera · 1200 × 600 dpi* quando i DPI orizzontali e verticali sono diversi). L’ultima voce del menu, **Gestisci stampanti…**, apre la tabella delle stampanti.
  - Menu nativo **Stampante** nella barra dei menu.
  - Tabella completa in **Impostazioni › Stampanti** (dalla voce **Gestisci stampanti…** del menu a discesa o da **Stampante › Gestisci stampanti…**).
- **Stampante predefinita attiva**: **generale 1200 dpi** (`1200 × 1200 dpi`): la scelta più utile per la maggior parte delle macchine digitali e offset sul mercato.

#### Elenco delle stampanti predefinite

| Nome | Orizzontale (dpi) | Verticale (dpi) | Note |
| :--- | :---: | :---: | :--- |
| `generale 1200 dpi` *(predefinita)* | 1200 | 1200 | Profilo generico a 1200 dpi: va bene per la maggior parte delle macchine digitali e offset |
| `HP T390/T420, Océ Varioprint` | 600 | 600 | Rotative / foglio continuo a 600 dpi |
| `HP Indigo 7K/12K/15K/100K` | 812,8 | 812,8 | Indigo serie 7K–100K standard |
| `HP Indigo 12K HD/15K HD` | 1625,6 | 1625,6 | Indigo serie HD |
| `Xerox Nuvera` | 1200 | 600 | Risoluzione asimmetrica |
| `Kyocera 15000C` | 600 | 1200 | Risoluzione asimmetrica |
| `Neos 1200x900 Vertical` | 1200 | 900 | Risoluzione asimmetrica |
| `Neos 900x1200 Horizontal` | 900 | 1200 | Risoluzione asimmetrica |

#### Come funziona

JBJ calcola la risoluzione effettiva di ogni immagine posizionata sul PDF (tenendo conto della matrice di trasformazione `cm` e di eventuali Form XObject / gruppi di trasparenza annidati). Se la risoluzione orizzontale o verticale differisce da quella della stampante scelta per più di `0,01 dpi`, l’immagine viene ricampionata alle dimensioni esatte in pixel richieste per la stampante selezionata.

Per le stampanti con **DPI asimmetrici** (orizzontale ≠ verticale), JBJ ricampiona gli assi X e Y in modo indipendente e adatta la geometria della maschera blue noise dei neri pieni stirando la tile lungo l’asse a risoluzione maggiore. Se la pagina del PDF ha una rotazione di `90°` o `270°` (attributo `/Rotate`, anche ereditato dal nodo delle pagine), JBJ scambia automaticamente gli assi orizzontale e verticale della stampante rispetto allo spazio utente della pagina, così i DPI finali corrispondono all’orientamento reale di stampa.

#### Gestire le stampanti in *Impostazioni › Stampanti*

- **Segno di spunta (`✓`)**: indica la stampante attualmente attiva per i lavori.
- **Usa questa**: seleziona una riga della tabella e premi *Usa questa* per impostarla come stampante attiva.
- **Aggiungi (`+`)**: inserisce una nuova riga (`Nuova stampante`, `1200 × 1200 dpi`) e apre subito la modifica del nome.
- **Rimuovi (`−` o `Backspace`/`Canc`)**: elimina la stampante selezionata. È obbligatorio mantenere almeno una stampante in elenco.
- **Modifica inline**: fai **doppio clic** su una cella (Nome, Orizzontale o Verticale) oppure premi `Invio` sulla riga selezionata. Usa `Tab` / `Shift+Tab` per spostarti fra le celle della stessa riga, `Invio` per confermare o `Esc` per annullare.
- **Intervallo valido**: da **50 a 5000 dpi** (arrotondato a 1 decimale); il nome non può essere vuoto.

---

### 3.2 Ricampionamento

#### Ridimensiona immagini
- **Dove si trova**: Barra laterale › Ricampionamento.
- **Valore predefinito**: **Attivo**.
- **Come funziona**: abilita il ricampionamento delle immagini bitmap a 1 bit (e delle immagini in scala di grigi a 8 bit quando è attivo *Grigi che sono tratto*) che risultano a una risoluzione diversa da quella della stampante scelta.
  - JBJ rileva la rotazione e l’eventuale riflessione (specchiatura) applicate nella pagina: la rotazione viene eseguita in modo bicubico direttamente sui pixel e l’immagine viene poi riposizionata centrata e allineata agli assi, mantenendo l’eventuale specchiatura.
  - Un’immagine ruotata di un angolo qualsiasi (per esempio 7°) diventa un’immagine dritta più grande, che contiene quella ruotata: JBJ la ritaglia esattamente sul contorno dell’immagine originale. Gli angoli in più non coprono quindi nulla di quello che sta sotto (retini, testi, fondi colorati, altre vignette) e i bordi dell’immagine restano pieni fino al contorno.
  - La risoluzione è misurata sulle dimensioni reali della pagina, anche nei PDF di grande formato che usano un’unità di misura ingrandita (`/UserUnit`).
  - Il file risultante viene compresso automaticamente scegliendo il formato più compatto tra **CCITT Group 4** e **Flate** (compressione senza perdita: i pixel restano identici). Il Group 4 è scritto riga per riga con la codifica più corta possibile, di norma più compatta di quella dei programmi di impaginazione.
  - Le immagini sostituite o tolte vengono eliminate dal file salvato, così il PDF elaborato non cresce senza motivo. Un’immagine originale resta solo se qualcosa la disegna ancora, per esempio l’aspetto di un’annotazione (timbro, campo di modulo) che usa le risorse della pagina.
- **Quando disattivarlo**: disattivalo se non vuoi ricampionare i pixel ma desideri eseguire soltanto la rimozione delle immagini fuori taglio, la modifica del nero o la conversione in `DeviceGray`.

#### Algoritmo
- **Dove si trova**: Barra laterale › Ricampionamento e Impostazioni › Ricampionamento.
- **Valore predefinito**: **JBJ area coverage** *(consigliato)*.
- **Valori disponibili**: `JBJ area coverage`, `Mitchell`, `Lanczos`, `Bicubico`, `B-Spline`.

##### JBJ area coverage (consigliato)

**JBJ area coverage** è l’algoritmo di JBJ per ricampionare le bitmap al tratto: lavora per **copertura d’area** da 1 bit a 1 bit.

*Un omaggio alle origini.* Questo tipo di algoritmo risale a **Creo Copydot Toolkit 4**, un software di prestampa di Creo, società canadese di Burnaby, nell’area di Vancouver, acquisita da Eastman Kodak il 15 giugno 2005. Il programma lavorava sulle scansioni ad alta risoluzione delle **pellicole retinate** usate per preparare le lastre. Poteva riallineare le separazioni e ricomporre ciano, magenta, giallo e nero (CMYK) in un’immagine composita. Per adattare una scansione alla risoluzione del dispositivo di prova o di stampa, era dotato anche del ricampionamento da 1 bit a 1 bit, che poi, per puro caso, è diventata la funzione per cui è stato il software più utilizzato in Giappone per ricampionare le bitmap, grazie alla sua efficacia e resistenza al moiré.

JBJ usa lo stesso tipo di algoritmo, scritto da zero, per adattare le bitmap al tratto alla risoluzione della macchina da stampa.

- **Il più efficace e il più veloce** tra gli algoritmi di JBJ: su un PDF di 192 pagine impiega circa la metà del tempo degli altri.
- **Come funziona**: lavora direttamente da 1 bit a 1 bit, senza immagine intermedia in scala di grigi e senza dithering finale. Per ogni pixel di uscita somma la parte di nero dei pixel originali che lo coprono, calcolata sul rapporto esatto tra la risoluzione dell’immagine e quella della stampante, poi decide bianco o nero con una diffusione dell’errore a rumore fisso che sposta il residuo a sinistra, sotto o a destra. Le zone piene e quelle vuote restano pulite.
- **Opzioni che non lo riguardano**: *Riduzione adattiva*, *Anti-aliasing minimo*, *Anti-aliasing massimo* e *Black lift* valgono solo per gli altri quattro algoritmi; con JBJ area coverage appaiono disattivate.
- **Immagini ruotate nella pagina**: prima vengono ruotate su pixel isotropi alla risoluzione originale e riportate a 1 bit con il **Dithering** scelto, poi ricampionate da JBJ area coverage esattamente ai DPI orizzontali e verticali della stampante (anche con risoluzioni asimmetriche, ad esempio 1200×600 o 600×1200 dpi).
- **Bordo destro dell’immagine**: con la maggior parte dei rapporti di scala (per esempio da 1177 a 1200 dpi) il filtro a copertura d’area arriva al margine destro dell’immagine con qualche pixel di anticipo e lascerebbe una sottile striscia bianca, larga fino a 3–4 pixel della stampante (circa 0,07 mm a 1200 dpi). JBJ riempie quelle colonne ripetendo l’ultima colonna ricampionata, così l’inchiostro arriva fino al bordo, anche nelle immagini al vivo.
- **Rapporti di scala estremi**: se il rapporto tra risoluzione sorgente e risoluzione della stampante esce dall’intervallo numerico del filtro JBJ area coverage, JBJ ricampiona automaticamente quell’immagine con **Mitchell** e lo segnala nel diario (`jbj.log`) e nel riepilogo finale.

##### Mitchell, Lanczos, Bicubico, B-Spline

Questi quattro algoritmi ricampionano la bitmap usando un filtro la cui larghezza è regolata dall’*Anti-aliasing minimo*. JBJ lavora sul risultato intermedio a 16 bit, applica l’eventuale sfocatura selettiva e infine torna a 1 bit con il **Dithering**:
  - **Mitchell** *(Mitchell-Netravali, B = 1/3, C = 1/3, supporto ±2)*: buon equilibrio tra nitidezza delle linee di china e contenimento del moiré sui retini.
  - **Lanczos** *(Lanczos-3, supporto ±3)*: il più nitido, adatto a tratto finissimo e tratteggi sottili, ma più propenso a creare leggeri aloni (*ringing*) sui contrasti netti e moiré su retini regolari.
  - **Bicubico** *(Catmull-Rom, B = 0, C = 0,5, supporto ±2)*: più inciso di Mitchell, con meno aloni di Lanczos; adatto a tavole con tratto deciso e pochi retini fitti.
  - **B-Spline** *(B-Spline cubica, B = 1, C = 0, supporto ±2)*: il più morbido, senza aloni; utile con retini molto fitti o difficili da stabilizzare contro il moiré.

#### Dithering
- **Dove si trova**: Barra laterale › Ricampionamento e Impostazioni › Ricampionamento.
- **Valore predefinito**: **Blue noise**.
- **Valori disponibili**: `Blue noise`, `Decorr3`.
- **Con JBJ area coverage**: non c’è dithering finale; il metodo scelto qui si usa solo per le immagini ruotate, dopo la rotazione e prima del ricampionamento.
- **Come funziona** (con gli altri quattro algoritmi): trasforma nuovamente il buffer a 16 bit (dopo ricampionamento, eventuale rotazione e post-elaborazione) in un’immagine pura a 1 bit:
  - **Blue noise** *(predefinito)*: applica una matrice di soglia periodica 64×64 generata con algoritmo *void-and-cluster* (seme deterministico). Produce una grana stocastica omogenea, priva di bande direzionali e molto veloce grazie al calcolo parallelo. Le alte luci quasi bianche (≥ 0,985) vengono lasciate carta pura senza puntini spuri.
  - **Decorr3**: diffusione d’errore serpentina con pesi decorrelati e perturbati casualmente (in modo deterministico), bias per blocco e per riga, jitter locale sulla soglia nelle zone ambigue, modulazione blue noise sui bordi e protezione delle alte luci (≥ 0,97). Inoltre, quando è selezionato `Decorr3`, la fase di post-elaborazione attiva una **micro-deformazione spaziale (*anti-moiré warp*)** nelle sole aree identificate ad alto rischio di pattern regolari. È più lento di *Blue noise* perché sequenziale; provalo se un retino specifico presenta ancora interferenze residue con *Blue noise*.

#### Riduzione adattiva
- **Dove si trova**: Barra laterale › Ricampionamento.
- **Valore predefinito**: **Attivo**.
- **Come funziona**: quando un’immagine viene ridotta in modo marcato, cioè oltre un fattore **2×** (`max(larghezza_orig / larghezza_dest, altezza_orig / altezza_dest) > 2,0`), JBJ applica automaticamente un incremento progressivo (curva quadratica fino a **4×**) ai parametri di ricampionamento:
  - aumenta sia *Anti-aliasing minimo* sia *Anti-aliasing massimo* fino a **`+0,30`**;
  - aggiunge fino a **`+0,12`** al *Black lift*: nelle forti riduzioni il retino tende a chiudersi e la tavola sembra più scura;
  - con dithering *Decorr3*, riduce la dimensione dei blocchi di bias da `8` a `4` pixel quando l’intensità dell’adattamento supera `0,3`.
- **Quando non interviene**: negli ingrandimenti e nelle riduzioni leggere fino a 2× non modifica i parametri impostati. È consigliabile lasciarla attiva.
- **Con JBJ area coverage**: non si applica.

#### Opzioni avanzate di ricampionamento

Le tre opzioni che seguono si trovano solo in **Impostazioni › Ricampionamento**, non nella barra laterale. **Non valgono per JBJ area coverage**: con quell’algoritmo appaiono attenuate.

##### Anti-aliasing minimo
- **Valore predefinito**: **`1,0`**.
- **Intervallo valido**: **`1,0` – `3,0`** (passo `0,05`).
- **Cosa fa**: regola la larghezza del filtro durante il ricampionamento con Mitchell, Lanczos, Bicubico o B-Spline.
  - **`1,0`** usa la larghezza di base del filtro, che già tiene conto del rapporto di riduzione. La *Riduzione adattiva*, se attiva, può allargarlo ulteriormente nelle forti riduzioni.
  - **Sopra `1,0`** il filtro media su un’area più ampia e ammorbidisce tutta la tavola. Per intervenire sulle zone critiche, lascia il minimo a `1,0` e regola l’*Anti-aliasing massimo*.
- JBJ porta a `1,0` i valori inferiori salvati nelle versioni precedenti. Sotto `1,0` il filtro si restringeva, accentuando alcuni bordi anche su bitmap a 1 bit e riducendo la protezione dal moiré in riduzione.

##### Anti-aliasing massimo
- **Valore predefinito**: **`1,1`**.
- **Intervallo valido**: **`1,0` – `3,0`** (passo `0,05`, sempre almeno pari all’*Anti-aliasing minimo*).
- **Cosa fa**: dopo il ricampionamento e l’eventuale rotazione, JBJ applica una sfocatura aggiuntiva prima del dithering. La differenza tra massimo e minimo regola il raggio della sfocatura. La mappa di rischio determina quanto applicarne in ogni zona. Con una differenza di `0,01` o meno, la sfocatura selettiva è disattivata.

##### Mappe di rischio moiré

JBJ esamina l’immagine intermedia in blocchi sovrapposti di **32 × 32 pixel**, con un nuovo blocco ogni **16 pixel**. Stima la copertura di nero, conta i passaggi tra chiaro e scuro nelle due direzioni e misura quanto si ripetono le sequenze orizzontali di pixel chiari o scuri della stessa lunghezza. Un retino fitto e regolare, con copertura tra il 25% e il 75%, può ottenere un punteggio alto. Campiture uniformi e contorni isolati tendono a ottenere punteggi bassi.

JBJ raccorda i punteggi tra blocchi vicini per evitare stacchi visibili. Dove il rischio è più alto, miscela una quota maggiore dell’immagine sfocata con quella ricampionata. Con **Debug** attivo, `*.blur_risk.tif` mostra questa stima in scala di grigi. Le zone più scure indicano rischio maggiore e il bianco indica rischio nullo. Con **Decorr3**, il file `*.pattern_risk.tif` mostra la stima separata usata per dosare piccoli spostamenti locali del retino. Le mappe servono a capire dove JBJ può intervenire. La prova di stampa resta il modo per verificare il moiré effettivo.

##### Black lift
- **Valore predefinito**: **`0`** (nessuno schiarimento).
- **Intervallo valido**: **`0` – `1`** (passo `0,01`).
- **Cosa fa**: **schiarisce** l’immagine ricampionata. Con un valore sopra `0` la tavola stampa più chiara. Lo schiarimento parte dai **bordi** delle zone nere (i pixel scuri accanto a pixel più chiari, soprattutto nei retini fitti individuati dall’analisi); il centro di una campitura piena non viene toccato.
- **Quando serve**:
  - con le **inkjet** che su certe carte spandono troppo la goccia e tendono a tappare i retini, stampando più scuro del voluto;
  - con immagini di partenza difettose, per esempio **scansioni troppo scure**.
- **Quando non serve**: con offset, macchine a toner e HP Indigo di solito non ha senso, a meno che il problema non sia nell’immagine di partenza.
- **Con le forti riduzioni**: quando la risoluzione si riduce molto, il retino tende a chiudersi e la tavola sembra più scura; la *Riduzione adattiva* aggiunge già uno schiarimento automatico (fino a `0,12`). Il *Black lift* si somma a quel valore: è l’opzione da toccare se si vuole schiarire di più.
- **Valori pratici**, se necessario: **`0,05` – `0,15`**.

---

### 3.3 Neri pieni e spazio colore

Per il nero ci sono due funzioni **separate**, ognuna con il suo interruttore e la sua percentuale. Si possono usare da sole o **insieme**. A queste si aggiunge la conversione in DeviceGray.

| Funzione | Interruttore e valore | Cosa fa al nero | Quando serve |
| :--- | :--- | :--- | :--- |
| **Retino blue noise** | *Retino blue noise* + *Copertura* (85 %) | Lo **buca** con un retino: il nero 100K stampa come un 85K simulato | Macchine digitali **a toner** che depositano troppo toner sul nero 100 |
| **Inchiostro K** | *Inchiostro K* + *Valore K* (100 %) | Lo lascia **pieno** ma ne **cambia il valore** (per esempio 100K → 85K) | Raramente: si è rivelato poco utile |
| **Converti in DeviceGray** | *Converti in DeviceGray* | Non lo cambia: lo dichiara come **solo nero** | Macchine il cui RIP tratta il CMYK come quadricromia anche quando C, M e Y valgono 0 |

**Usate insieme**, le due funzioni si sommano: il nero viene bucato dal retino *e* l’inchiostro che resta ha il valore K scelto.

#### Valgono solo per il nero stampato nero
*Retino blue noise*, *Inchiostro K* e *Converti in DeviceGray* agiscono **soltanto sul nero stampato nero**. Ogni altra bitmap e ogni altra maschera resta esattamente com’è, anche con tutte e tre le opzioni attive: viene solo ricampionata.

È **nero stampato nero**:
- grigio `0` (`0 g`, anche in un grigio calibrato `CalGray` o con profilo ICC a 1 canale);
- RGB `0 0 0`;
- CMYK `0 0 0 100` (solo K al 100 %, senza ciano, magenta o giallo);
- la separazione chiamata `Black` al 100 %;
- in una tavolozza `Indexed`, la voce che vale esattamente uno di questi neri.

**Non** è nero stampato nero, e quindi non viene mai toccato:
- un colore di quadricromia (per esempio `0 1 1 0 k`, rosso);
- una **tinta piatta** (lastra Pantone, `Separation` con un nome diverso da `Black`) o uno spazio multicanale (`DeviceN`);
- una tavolozza `Indexed` senza una voce di nero puro (per esempio bianco e blu);
- un **nero ricco** (per esempio `60 40 40 100`): è stampato con quattro inchiostri;
- una **retinatura di nero** (per esempio K 80 % o K 95 %) e una bitmap in scala di grigi il cui inchiostro è un grigio (per esempio `/Decode [0.45 1]`);
- il **bianco** (`0 0 0 0 k`);
- una maschera dentro un motivo a tassello non colorato (*uncolored pattern*): il suo colore lo decide chi disegna il motivo, e JBJ non lo dà per nero.

Le maschere (*stencil*, `ImageMask`) non hanno un colore proprio: stampano nel colore di riempimento attivo nel punto in cui la pagina le disegna. JBJ guarda quel colore per **ogni singolo disegno**: se la stessa maschera, o lo stesso oggetto riutilizzato (Form XObject), è disegnata una volta in nero e una volta in Pantone, cambia solo il disegno nero. Nei manga capita spesso, per esempio nella prima pagina, che una figura sia composta da **due maschere sovrapposte nello stesso punto**: una dipinta in **bianco** che scontorna sopra un fondo nero pieno, e sopra una dipinta in **nero** con il tratto.

| Processo | Nero stampato nero | Qualsiasi altro colore (bianco, quadricromia, Pantone, tavolozza, nero ricco, retinatura di nero) |
| :--- | :--- | :--- |
| Ricampionamento alla risoluzione della stampante | Sì | **Sì**: anche i retini delle maschere bianche o colorate vengono portati ai DPI della macchina, così non producono moiré |
| *Togli immagini fuori taglio* | Sì | Sì |
| *Retino blue noise* | Sì | **No**: in una maschera bianca i fori farebbero riaffiorare il nero sottostante, in una colorata stamperebbero puntini di un altro colore |
| *Inchiostro K* | Sì | **No** |
| *Converti in DeviceGray* | Sì | **No**: il colore andrebbe perso |

Il controllo finale del file scritto verifica anche questa regola: se il colore di una maschera che non era nero pieno risultasse cambiato, JBJ non salva il PDF.

**Come avviene la conversione in DeviceGray** dipende dal tipo di immagine:
- **Maschere**: cambia il colore con cui la maschera è disegnata. Per esempio `0 0 0 1 k` (CMYK, 100 K) diventa `0 g` (DeviceGray), oppure `0.15 g` con *Inchiostro K* all’85 % (la scala di DeviceGray è invertita: 1 − 0,85).
- **Bitmap a 1 bit con spazio colore proprio** (per esempio una tavolozza `Indexed` nero/bianco, anche costruita sopra la separazione `Black`): cambia lo spazio colore dell’immagine in `DeviceGray`. Quale dei due valori dei pixel stampa nero, ed eventualmente il valore K, viene scritto nel `/Decode`. Le bitmap con il bianco trasparente restano trasparenti.
- In entrambi i casi la conversione viene **saltata in sovrastampa** (vedi *Converti in DeviceGray*).

#### Retino blue noise
- **Dove si trova**: Barra laterale › Neri pieni, e Impostazioni › Neri pieni nel gruppo *Retino blue noise (macchine a toner)*.
- **Valore predefinito**: **Disattivo**.
- **A cosa serve**: le macchine digitali **a toner** non possono modulare la quantità di colore che depongono sul foglio, come fanno le inkjet con la dimensione della goccia, e non hanno il doppio trasferimento di HP Indigo, i cui inchiostri liquidi penetrano nella carta. Sul nero 100 il toner è spesso troppo: le campiture si lucidano, si crepano o si sfogliano. Il retino toglie una parte del toner bucando il nero con micro-fori che a occhio nudo non si vedono.
- **Quando non usarlo**: con inkjet e HP Indigo di solito non serve.
- **Come funziona**: sulle immagini al tratto a 1 bit in **nero stampato nero** (comprese le maschere stencil disegnate in nero pieno; vedi *Valgono solo per il nero stampato nero*) JBJ apre micro-fori bianchi distribuiti con una tile blue noise *void-and-cluster* (base 128 pixel, adattata ai DPI asimmetrici) all’interno delle sole campiture nere grandi. Contorni, testi, linee sottili e punti di retino restano pieni.
  - Maschere e bitmap di qualsiasi altro colore non vengono mai bucate. Per esempio il bianco che scontorna una figura sopra un fondo nero pieno resta compatto, altrimenti dai fori riaffiorerebbe il nero sottostante; lo stesso vale per una maschera in retinatura di nero (per esempio K 80 %), in un colore di quadricromia o in Pantone.
  - Una tavolozza `Indexed` viene bucata solo se è nero su bianco carta: con il nero su un fondo colorato (per esempio nero su giallo) i fori stamperebbero puntini gialli. Il suo nero può comunque prendere il *Valore K*.
  - Agisce dopo il ricampionamento e anche sulle immagini già alla risoluzione della stampante (nel piano compaiono come *Modifica il nero*).
  - Quando l’interruttore è spento, *Copertura* e gli altri valori del gruppo appaiono attenuati.

#### Copertura
- **Dove si trova**: Barra laterale › Neri pieni e Impostazioni › Neri pieni.
- **Valore predefinito**: **`85 %`**: il nero pieno stampa come un nero 85K simulato (85 % di toner, 15 % di micro-fori).
- **Intervallo valido**: **`1 %` – `100 %`**. Con **`100 %`** non viene fatto nessun foro.
- **Valori tipici** per le macchine a toner: **`80 %` – `90 %`**.

#### Pixel di bordo da mantenere
- **Dove si trova**: Impostazioni › Neri pieni.
- **Valore predefinito**: **`3` pixel**.
- **Intervallo valido**: **`0` – `100` pixel** (numero intero). Agisce quando *Retino blue noise* è attivo e *Copertura* è sotto il 100 %.
- **Come funziona**: prima di inserire i micro-fori, JBJ erode i bordi di ogni campitura nera di questo numero di pixel (distanza di Chebyshev 8-connessa). In tal modo i contorni esterni delle vignette, dei balloon, delle lettere e dei tratti mantengono il nero pieno al 100 % senza seghettature o alleggerimenti sui margini.
- **Nota sui DPI**: il valore è espresso in **pixel alla risoluzione della stampante**. A 1625,6 dpi, 3 pixel corrispondono a circa 0,047 mm; a 600 dpi corrispondono a circa 0,127 mm.

#### Area minima del nero pieno
- **Dove si trova**: Impostazioni › Neri pieni.
- **Valore predefinito**: **`1200` pixel**.
- **Intervallo valido**: **`0` – `10 000 000` pixel** (numero intero, passo `100` nei controlli). Agisce quando *Retino blue noise* è attivo e *Copertura* è sotto il 100 %.
- **Come funziona**: solo le regioni nere continue (4-connesse) con almeno questo numero di pixel vengono bucate. Testi, linee sottili, punti di retino e piccoli dettagli sotto la soglia restano completamente intatti.
- **Nota sui DPI**: anche questo valore è in **pixel alla risoluzione della stampante**. Ad esempio, a 1200 dpi un quadrato di 1×1 mm contiene circa 2230 pixel; a 600 dpi ne contiene circa 558.

#### Soglia del nero pieno
- **Dove si trova**: Impostazioni › Neri pieni.
- **Valore predefinito**: **`20`**.
- **Intervallo valido**: **`0` – `255`** (numero intero).
- **Come funziona**: parametro mantenuto dalla versione Java originale (dove indicava il valore massimo 0–255 su scala di grigi per considerare pieno un pixel). Nella pipeline a 1 bit di JBJ il nero vale `0` e il bianco vale `255`: qualunque valore tra **`0` e `254`** seleziona allo stesso modo tutti i pixel neri, mentre **`255`** includerebbe anche la carta bianca. **Lascia sempre il valore predefinito `20`** (e non impostare `255`).

#### Inchiostro K
- **Dove si trova**: Barra laterale › Neri pieni (*Inchiostro K*, con *Valore K* sulla stessa riga), e Impostazioni › Neri pieni nel gruppo *Inchiostro K*.
- **Valore predefinito**: interruttore **Disattivo**, *Valore K* **`100 %`** (nero pieno, 100K).
- **Intervallo valido** di *Valore K*: **`10 %` – `100 %`** (le frecce vanno a passi di `5 %`, ma si può scrivere qualunque valore intero, per esempio `99 %`). Solo **`100 %`** lascia il nero com’è: anche `99 %` viene applicato. Quando l’interruttore è spento il valore appare attenuato.
- **Cosa fa**: il nero **non viene bucato**, resta pieno, ma cambia l’inchiostro: in quadricromia un nero 100K diventa, per esempio, 85K. Nella pratica si è rivelato poco utile; per i problemi di interpretazione del nero da parte del RIP serve piuttosto *Converti in DeviceGray*.
- **Con DeviceGray**: in `DeviceGray` la scala è invertita, il nero pieno vale `0` e il bianco `1`. Se è attivo anche *Converti in DeviceGray*, JBJ fa la conversione da solo: 100K diventa grigio `0`, 85K diventa grigio `0,15` (cioè `1 − 0,85`).
- **Come funziona** (a livello di oggetto PDF, senza toccare i pixel):
  - **Maschere stencil (`ImageMask`)**: se il riempimento è nero stampato nero, la singola maschera viene disegnata con il nero al valore scelto (`q <colore> /Maschera Do Q`), senza alterare il resto della pagina né le maschere colorate. Il colore conta anche quando la maschera sta in un oggetto riutilizzato (Form XObject) che la pagina disegna con una tinta piatta: in quel punto la maschera resta nella sua tinta, mentre gli altri disegni in nero dello stesso oggetto prendono il valore K. Bianco, colori di quadricromia, tinte piatte, `DeviceN`, nero ricco e retinature di nero non cambiano mai (vedi *Valgono solo per il nero stampato nero*).
  - **Immagini indicizzate (`Indexed`)**: le sole voci della palette che sono nero puro prendono il valore scelto (purché non sia attivo *Converti in DeviceGray*); le altre voci, colori compresi, restano com’erano. Sono riconosciuti gli spazi colore dichiarati tramite nome nelle risorse (`/Resources /ColorSpace`) e anche le palette indicizzate costruite sopra la separazione `Black` (`/Separation /Black`), mentre le tinte piatte restano sempre intatte.
  - **Separazione `Black` «a soglia»**: alcuni programmi di impaginazione esportano le bitmap nella separazione `Black` con un colore alternativo a soglia (sotto il 50 % nessun inchiostro, sopra il 100 %). In ogni flusso che usa l’alternativo (prove colore, anteprime, RIP che convertono) un valore K sotto il 50 % farebbe **sparire** il disegno e uno sopra lo lascerebbe **pieno**. Per questo JBJ controlla la separazione prima di cambiarne la tinta: se non stampa le tinte come tinte, quel nero resta com’è (ricampionato, eventualmente bucato dal retino o convertito in DeviceGray) e il registro lo annota (*K value not applied*). Vale sia per le maschere sia per le palette.
  - **Immagini convertite in `DeviceGray`**: il valore, già invertito, va nell’array `/Decode`, anche quando la stessa immagine è stata bucata dal retino.

#### Converti in DeviceGray
- **Dove si trova**: Barra laterale › Neri pieni (passando il puntatore sulla riga compare la spiegazione *Il RIP lo tratta come solo nero (K)*).
- **Valore predefinito**: **Disattivo**.
- **A cosa serve**: alcuni RIP trattano le immagini in CMYK come quadricromia anche quando C, M e Y valgono 0. Un’ulteriore conversione o un nuovo ricampionamento nel RIP può generare moiré. Dichiarare l’immagine in `DeviceGray` aiuta il RIP a trattarla come solo nero. Il risultato dipende anche dalle impostazioni della macchina e dalla corrispondenza con la risoluzione di stampa.
- **Come funziona**: imposta lo spazio colore **`DeviceGray`** sulle immagini al tratto in **nero stampato nero** (salvate per esempio come `ICCBased`, `CalGray` o `Indexed` nero/bianco, anche quando referenziate per nome in `/Resources`), sui riempimenti delle maschere stencil disegnate in nero pieno e sui residui in scala di grigi a 1 componente. Su qualsiasi altro colore non ha **nessun effetto** (vedi *Valgono solo per il nero stampato nero*).
  - **Protezione sovrastampa (`/OP` / `/op`)**: se l’immagine o la maschera è disegnata con la **sovrastampa di riempimento attiva** (`/op true`, oppure `/OP true` quando `/op` è omesso nello stato grafico `ExtGState`), *Converti in DeviceGray* **non agisce anche se l’opzione è selezionata**: convertire in `DeviceGray` farebbe infatti forare le lastre C/M/Y sottostanti invece di sovrastamparle. In questi casi lo spazio colore resta intatto, mentre ricampionamento, *Retino blue noise* e *Inchiostro K* (nello spazio colore originale) continuano a essere applicati regolarmente; JBJ segnala il numero di elementi saltati sia in *Cosa farà JBJ* sia nel riepilogo finale.
  - **Immagini indicizzate (`Indexed`)**: diventano `DeviceGray` solo se i loro due colori sono nero e bianco carta. Una tavolozza con il nero su un fondo colorato (per esempio nero su giallo) resta com’è, perché in `DeviceGray` il colore del fondo diventerebbe carta bianca. Il controllo finale del file scritto verifica anche questo.
  - Lascia quindi intatti i colori di quadricromia, le tinte piatte (`Separation`), gli spazi multicanale (`DeviceN`), le immagini indicizzate senza nero puro, il nero ricco, le retinature di nero e le maschere disegnate con un colore diverso dal nero pieno (anche quando il colore arriva dalla pagina che disegna l’oggetto in cui si trovano).
  - **Grigi calibrati (`CalGray`, `ICCBased` a 1 canale)**: nelle immagini e nei residui a 8 bit JBJ non si limita a cambiare l’etichetta del colore. Prima applica ai pixel la curva dei toni dello spazio di partenza (la `Gamma` di `CalGray`, la curva `kTRC` del profilo ICC, per esempio *Dot Gain 20%*), poi li riscrive in `DeviceGray`, così i grigi restano chiari o scuri come prima. Se la curva è già vicina a quella di `DeviceGray` (gamma 2,2), i pixel restano quelli originali. Se il profilo ICC non è un profilo di grigio valido o la sua curva non si legge, *Converti in DeviceGray* **non agisce** su quell’immagine: JBJ lo segnala in *Cosa farà JBJ* e nel diario (`jbj.log`). Le immagini a 1 bit usano solo il bianco e il nero della curva e vengono convertite normalmente.
  - Se un’immagine è già alla risoluzione della stampante, JBJ cambia solo il dizionario dell’immagine o il riempimento, senza riscrivere i pixel. Se la stessa immagine XObject è riutilizzata anche altrove senza modifiche (ad esempio in un’altra pagina a colori o nell’aspetto di un’annotazione), JBJ scrive una sola copia modificata, condivisa da tutte le pagine che ne hanno bisogno, e lascia invariati gli altri usi.

---

### 3.4 Pagina

#### Togli immagini fuori taglio
- **Dove si trova**: Barra laterale › Pagina e verifica.
- **Sottotitolo UI**: *Fuori dal formato di taglio (TrimBox)*.
- **Valore predefinito**: **Disattivo**: le immagini fuori dal formato di taglio restano nel PDF, finché non attivi l’opzione. Chi l’aveva già attivata o disattivata nelle versioni precedenti mantiene la propria scelta.
- **Come funziona**: confronta il rettangolo di ingombro di ciascuna immagine con il **TrimBox** della pagina (se assente, usa il `CropBox`, altrimenti il `MediaBox`, intersecati con il `MediaBox`).
  - Se l’immagine cade **interamente** fuori dal taglio (con una tolleranza di `1,5 pt`, cioè circa `0,53 mm`), JBJ rimuove l’istruzione di disegno (`Do`) dallo stream della pagina o del form e ripulisce le risorse XObject non più utilizzate.
  - Un’immagine che entra anche solo in parte nel formato di taglio resta, qualunque sia la parte fuori: quella dentro può stampare (per esempio una scansione grande inserita in una cornice piccola, di cui si vede solo il pezzo dentro il formato).
  - Questa regola ha la precedenza su tutte le altre azioni (un’immagine fuori taglio viene rimossa senza essere ricampionata).
  - Le immagini in scala di grigi (> 1 bit) vengono controllate solo se è attivo anche *Grigi che sono tratto*.

#### Grigi che sono tratto
- **Dove si trova**: Barra laterale › Pagina e verifica.
- **Sottotitolo UI**: *Controlla e ricampiona come bitmap*.
- **Valore predefinito**: **Disattivo**.
- **Come funziona**: individua automaticamente tra le immagini in scala di grigi a **8 bit, 1 componente** (`DeviceGray`, `CalGray`, `ICCBased` a 1 canale, non compresse JPEG/JPX) quelle che contengono tratto o fumetto (con pixel quasi neri da `0` a `4`), escludendo automaticamente le fotografie a tono continuo senza alterarle.
  - **Riconoscimento prudente**: un’immagine non viene trattata come tratto se una sfumatura scura scende fino al nero, per esempio un’ombra all’aerografo o la parte scura di una foto inserita nella tavola. In quel punto la separazione a `4`/`5` disegnerebbe un gradino netto dove la sfumatura diventa maschera a 1 bit. JBJ cerca i contorni continui lunghi almeno 48 pixel in cui il nero confina con una fascia di grigi molto scuri (`5`–`24`) profonda almeno due pixel. I bordi del tratto, netti o sfumati, e i retini non contano. L’immagine resta allora intatta, come le fotografie.
  - I pixel quasi neri (`0..4` su `255`) vengono separati, ricampionati a 1 bit alla risoluzione della stampante (o mantenuti alla risoluzione corrente se solo i neri vanno regolati) e disegnati come maschera stencil (`ImageMask`). Su questa maschera vengono applicati regolarmente anche *Retino blue noise* e *Inchiostro K*; in caso di sovrastampa attiva (`/op` / `/OP`), JBJ evita `DeviceGray` e dipinge la maschera come solo nero CMYK (`0 0 0 K k`) preservando le lastre sottostanti.
  - **Grigi calibrati in sovrastampa**: se un’immagine grigia in `CalGray` o `ICCBased` è disegnata in sovrastampa, JBJ **non la separa** e la lascia com’era. Il tratto andrebbe in nero CMYK, mentre il residuo resterebbe in uno spazio calibrato che il RIP converte per conto suo: la stessa immagine verrebbe stampata con due trattamenti diversi. JBJ lo segnala in *Cosa farà JBJ* e nel diario (`jbj.log`).
  - I restanti livelli di grigio (da `5` a `255`, con i pixel estratti sostituiti da bianco `255`) restano come immagine di fondo a 8 bit posizionata esattamente sotto la maschera (mantenendo orientamento e matrice originali anche su immagini ruotate).
  - Eventuali grigi compressi con JPEG (`DCTDecode`), JPX (`JPXDecode`), diversi da 8 bit o con spazi colore a più componenti vengono segnalati come non supportati e lasciati intatti.

---

### 3.5 Impostazioni Generali

Apri **Impostazioni** (`⌘,` / `Ctrl+,`) e seleziona la scheda **Generali**:

- **Aspetto** *(solo informativo)*: JBJ segue automaticamente il tema chiaro o scuro configurato nel sistema operativo (su macOS: *Impostazioni di Sistema › Aspetto*) e cambia aspetto dal vivo senza opzioni interne.
- **Lingua** (`language`):
  - **Come il sistema** *(predefinito)*: usa l’inglese se la lingua del sistema operativo inizia con `en`, altrimenti l’italiano.
  - **Italiano** / **English**: forza immediatamente la lingua scelta nelle finestre, nella barra dei menu e in questa guida, che esiste in italiano e in inglese.
  - La preferenza di lingua viene conservata anche quando ripristini i valori predefiniti.
- **Cartella del PDF elaborato** (`outputFolder`):
  - **Stessa cartella dell’originale** *(predefinito)*: salva automaticamente accanto al PDF aperto.
  - **Chiedi ogni volta**: mostra la finestra *Salva come* al momento in cui premi **Avvia** (a meno che tu non abbia già scelto un percorso manuale con *Cambia…*).
- **Nome del file** (`outputPrefix`):
  - **Valore predefinito**: `Processed_` *(produce `<prefisso><nome originale>.pdf`)*.
  - Caratteri non validi nei nomi di file (`/ \ : * ? " < > |`) vengono rimossi automaticamente; un prefisso vuoto o composto da soli spazi non è permesso (torna a `Processed_`) per impedire la sovrascrittura dell’originale.
- **Informazioni**: mostra la versione di JBJ installata e il copyright, con il collegamento **Contratto di licenza…** per rileggere il contratto (vedi [Contratto di licenza](#contratto-di-licenza)). Non si modifica.
- **Ultima cartella aperta**: JBJ ricorda automaticamente l’ultima cartella usata nella finestra di apertura file (`lastpath`) e la conserva anche dopo un ripristino.
- **File recenti**: JBJ conserva gli ultimi 10 PDF aperti nel menu **Archivio › Apri recenti**, distinguendo automaticamente la cartella se due file hanno lo stesso nome; la voce **Cancella menu** svuota l’elenco, che viene comunque conservato dopo il ripristino predefiniti.

---

### 3.6 Impostazioni Avanzate

Apri **Impostazioni** (`⌘,` / `Ctrl+,`) e seleziona la scheda **Avanzate**:

- **Verifica conformità — Controlla pagine e immagini prima di salvare** (`conformanceCheck`):
  - **Valore predefinito**: **Disattivo**.
  - È lo stesso interruttore della sezione *Conformità* nella barra laterale (i due controlli restano sincronizzati). Per la descrizione completa dei due controlli eseguiti prima del salvataggio, consulta [Conformità](#37-conformità).
- **JBIG2 — Elabora le immagini JBIG2 compresse senza perdita** (`jbig2`):
  - **Valore predefinito**: **Disattivo**. Le pagine che contengono un’immagine `JBIG2` restano **intatte al byte** e vengono segnalate, come per gli altri formati non supportati.
  - **Quando è attivo**: JBJ decodifica le immagini `JBIG2` **compresse senza perdita** (codificate pixel per pixel, in “regioni generiche”), le ricampiona e le tratta come le altre immagini al tratto, poi le riscrive in `CCITT G4` o `Flate`, mai in `JBIG2`. Il file elaborato può essere **più pesante** dell’originale.
  - **Le immagini `JBIG2` a simboli o a retino restano sempre intatte**, anche con l’opzione attiva, e sono segnalate come *JBIG2 a simboli* o *JBIG2 a retino, probabile compressione con perdita* (e *JBIG2 con rifinitura*). Sono le codifiche con cui il `JBIG2` comprime *con perdita*: l’encoder raggruppa le forme “abbastanza simili” (lettere, ma anche i punti di un retino) e le ridisegna tutte uguali. I punti sostituiti perdono la posizione esatta che la loro forma portava, e un retino può uscire con bande o un tono diverso già nell’immagine sorgente. Nessun ricampionamento può toglierli, quindi far coincidere la risoluzione con la stampante non avrebbe senso.
  - JBJ lascia intatta la pagina anche quando l’immagine `JBIG2` non è a 1 bit con un solo canale, ha altri filtri oltre a `JBIG2Decode`, dichiara al suo interno una dimensione diversa da quella del PDF, è a strisce di altezza sconosciuta o è troncata. Se invece i dati di un’immagine da elaborare risultano danneggiati, JBJ si ferma senza salvare, come per ogni immagine danneggiata: spegni l’opzione per lasciare intatte quelle pagine.
  - Con **Verifica conformità** attiva, la pagina originale viene resa da un decodificatore `JBIG2` diverso da quello usato per l’elaborazione: in casi rari la verifica può segnalare una differenza che dipende dal decodificatore e non da JBJ.
- **Debug — Conserva la cartella di lavoro e il diario dettagliato** (`debug`):
  - **Valore predefinito**: **Disattivo**.
  - **Quando è disattivo**: JBJ lavora interamente in memoria senza creare cartelle temporanee su disco, e scrive nel file di log solo le righe sintetiche di avvio e fine lavoro.
  - **Quando è attivo**:
    - scrive nel diario `jbj.log` il dettaglio di ogni singola immagine elaborata (dimensioni prima/dopo, DPI, rotazione, numero di fori inseriti, cambi di colore, tempi);
    - crea accanto al PDF di uscita una cartella `<nome_output>_jbj_debug/` contenente i file TIFF di controllo e le eventuali mappe di rischio (eventuali file `.tif`/`.tiff` rimasti da un’esecuzione precedente nella stessa cartella vengono rimossi all’avvio):
      - `Page_<n>_<nome>_input.tiff` (immagine estratta prima del ricampionamento);
      - `Page_<n>_<nome>.tiff` (risultato finale a 1 bit);
      - `Page_<n>_<nome>_G.tiff` (residuo grigio 8 bit per immagini separate con *Grigi che sono tratto*);
      - `Page_<n>_<nome>.blur_risk.tif` (mappa delle zone a rischio moiré usata da *Anti-aliasing massimo*; non viene creata con JBJ area coverage);
      - `Page_<n>_<nome>.pattern_risk.tif` (mappa di rischio moiré, generata quando è attivo il dithering *Decorr3*);
      - `Page_<n>_conformita_orig.tif`, `Page_<n>_conformita_out.tif` e `Page_<n>_conformita_diff.tif` (resi della pagina originale, della pagina elaborata e mappa delle differenze, salvati quando **Verifica conformità** e **Debug** sono entrambi attivi e la pagina `<n>` non supera uno dei controlli su sovrapposizioni, geometria o immagine).
- **Diario — Mostra nel Finder** *(Mostra nella cartella su Windows e Linux)*: apre nel file manager di sistema il file `jbj.log` nella cartella dei log dell’applicazione (creandolo se non esiste ancora), con orario locale e fuso orario del sistema. Quando il file supera circa 2 MB, JBJ lo archivia automaticamente come `jbj.1.log`.
- **Valori predefiniti — Ripristina…**: previa conferma, riporta tutte le opzioni di elaborazione e l’elenco delle stampanti ai valori iniziali. **Lingua**, **ultima cartella aperta** e **file recenti** vengono mantenuti.

---

### 3.7 Conformità

#### Verifica conformità
- **Dove si trova**: Barra laterale › Pagina e verifica (spiegazione al passaggio del puntatore: *Controlla testi, balloon e registro immagini*) e Impostazioni › Avanzate (*Controlla pagine e immagini prima di salvare*). I due interruttori sono sincronizzati.
- **Valore predefinito**: **Disattivo**.
- **Impatto sui tempi quando è disattivo**: quando l’interruttore è disattivato, la fase di verifica non viene eseguita; al suo posto gira il più leggero **controllo di presenza delle immagini** (vedi *Interruzione, fail-fast e protezione dell’originale*), che aggiunge pochi decimi di secondo per pagina con immagini ricampionate. Con la verifica accesa il controllo di presenza non serve: la verifica controlla le stesse cose e molte altre.
- **Come funziona**: quando è attivo, prima del salvataggio (tra *Riscrittura pagine* e *Salvataggio*) JBJ esegue **controlli indipendenti** su ogni pagina modificata, comprese quelle in cui è cambiato solo il colore del nero (*Inchiostro K*, *Converti in DeviceGray*) e quelle da cui sono state tolte immagini fuori taglio, anche quando l’immagine tolta stava in un modulo condiviso con altre pagine. Le pagine lasciate intatte al byte (perché non richiedevano modifiche o perché contenenti formati a 1 bit non supportati) sono già garantite identiche all’originale:
  1. **Controllo 1 — PDF e livelli sovrapposti**: con le bitmap tolte da entrambe le pagine, testi, balloon, filetti, maschere di ritaglio, font e immagini a colori devono risultare **identici al singolo pixel** rispetto alla pagina originale. Poi, con le bitmap al loro posto, una bitmap non deve mai scurire la carta bianca (per esempio dentro un balloon o fuori dal suo tracciato di ritaglio) né coprire testi e filetti; al contrario, nessuna zona di nero pieno deve diventare carta bianca (un’immagine sparita, tagliata o coperta). I punti sospetti vengono riesaminati **a 1200 dpi senza sfumature**, come li stamperebbe la macchina: un bordo d’immagine spostato di uno o due punti macchina è normale nel ricampionamento e non blocca il lavoro, mentre una vera sbavatura d’inchiostro sulla carta bianca (anche una linea sottile) sì. I fori del *Retino blue noise* sono bianchi per scelta e non contano, entro la quantità prevista dalla *Copertura*.
  2. **Controllo 2 — Immagine reinserita**: verifica innanzitutto che posizione e dimensioni dell’immagine coincidano con l’originale. Poi confronta la **pagina originale e quella elaborata ridotte a circa 72 dpi** (con media delle aree, così retino e ricampionamento non contano), sul riquadro di ogni immagine: lo scopo non è l’identità al pixel, impossibile dopo un ricampionamento, ma accertare che l’immagine sia **ancora leggibile e integrata correttamente nella pagina**. Blocca il lavoro se l’immagine risulta invertita, specchiata, ruotata, illeggibile, vuota o tutta nera, troncata, spostata, finita sotto un riquadro, oppure se una bitmap colorata (maschera con colore di riempimento) esce nera o con un altro colore. Cerca anche i **pezzi mancanti locali**: una zona contigua più grande di circa 2 mm² (un quadratino di 1,4 mm di lato) in cui l’inchiostro della pagina elaborata esce da quanto permettono le impostazioni del nero blocca il lavoro, anche su un retino chiaro e anche quando il resto dell’immagine combacia perfettamente. Sui libri reali di prova un ricampionamento corretto non produce mai zone del genere. Limite noto: sulle immagini disegnate con opacità molto ridotta (per esempio una velatura al 15 %) le differenze restano troppo deboli per essere viste. Le variazioni d’inchiostro previste da *Retino blue noise*, *Inchiostro K*, *Converti in DeviceGray* e *Sollevamento del nero* sono tollerate. Nel registro (`jbj.log`) JBJ annota per ogni lavoro la corrispondenza più bassa trovata e la zona più diversa, con la percentuale di differenza.
  3. **Controllo 3 — Immagini tolte fuori taglio**: sulle pagine da cui *Togli immagini fuori taglio* ha tolto qualcosa, la pagina originale e quella senza le immagini tolte devono risultare uguali **dentro il formato di taglio** (con un margine di 1,5 pt sul bordo). JBJ toglie solo le immagini che stanno interamente fuori dal taglio, quindi questo controllo è una rete di sicurezza: se un’immagine tolta stampasse comunque qualcosa dentro il formato, toglierla cancellerebbe inchiostro visibile e il lavoro si ferma. Per tenerla, spegni *Togli immagini fuori taglio*.
- **Memoria**: le pagine vengono verificate **a blocchi di 8**. Per ogni blocco JBJ prepara soltanto ciò che quelle pagine disegnano, le confronta e libera la memoria prima del blocco successivo. Il PDF originale non viene caricato una seconda volta: JBJ rilegge dal disco solo i dati delle pagine del blocco. Così la memoria usata dipende dal blocco e non dalla lunghezza del libro.
- **Esito e diagnostica**:
  - Se tutte le pagine modificate superano entrambi i controlli, JBJ salva il PDF e riporta nel riepilogo finale **«N pagine verificate»** *(«1 pagina verificata» per una sola pagina)*.
  - Se anche una sola pagina non supera la verifica, scatta la regola **fail-fast**: JBJ si ferma prima del salvataggio indicando la pagina e il tipo di errore, senza scrivere alcun PDF su disco. I dettagli tecnici vengono registrati in `jbj.log`; se è attivo anche **Debug**, nella cartella `<nome_output>_jbj_debug/` vengono salvati `Page_<n>_conformita_orig.tif`, `Page_<n>_conformita_out.tif` e `Page_<n>_conformita_diff.tif`.

### 3.8 Licenza

JBJ elabora i PDF solo con una **licenza valida**. La licenza è intestata alla tua azienda, riconosciuta dalla **partita IVA**, e vale su **tutti i computer dell’azienda**, in tutte le sedi con la stessa partita IVA. Le altre società del gruppo sono coperte solo se sono nominate nell’ordine (in quel caso le vedi elencate nella licenza). Ci sono due modi di acquistarla:

- **licenza annuale**: ha una **data di scadenza** e non c’è tolleranza: vale fino alla fine dell’ultimo giorno indicato, ora italiana; si rinnova ogni anno;
- **licenza perpetua**: **non scade mai** e comprende **un anno di aggiornamenti** (o il periodo scritto nella licenza). Le versioni di JBJ uscite entro la fine degli aggiornamenti funzionano per sempre; quelle uscite dopo non elaborano con quella licenza, finché non rinnovi gli aggiornamenti. La data di uscita di una versione è quella della sua pubblicazione, scritta dentro JBJ: non cambia se la stessa versione viene reinstallata o preparata di nuovo.

La licenza arriva come file **`.jbjlic`** (di solito per posta elettronica). JBJ la verifica sul computer, **senza collegarsi a internet**, e non scrive nulla della licenza nei PDF elaborati.

#### Installare la licenza

Hai tre modi, tutti equivalenti:

- **Impostazioni › Licenza › Installa licenza…** e scegli il file `.jbjlic`;
- **trascina il file `.jbjlic`** sulla finestra principale di JBJ (si apre il pannello Licenza con l’esito);
- **Impostazioni › Licenza › Incolla licenza…**: incolla il testo del file e premi **Installa**. Serve quando la posta blocca l’allegato: chiedi di ricevere il testo nel corpo del messaggio.

Il pannello si apre anche dal menu **JBJ › Licenza…**. Su un computer usato da più persone, il reparto informatico può copiare il file `.jbjlic` una volta per tutti gli utenti in `/Library/Application Support/JBJ` (macOS), `%ProgramData%\JBJ` (Windows) o `/etc/jbj` (Linux).

Se il file è danneggiato, modificato o non emesso per JBJ, il pannello lo dice in rosso e la licenza installata prima resta valida.

#### Cosa mostra il pannello

- **Stato**: *Valida fino al …*, *Valida fino al …: mancano N giorni* (negli ultimi 30 giorni), *Scaduta il …*, *Valida dal …* (una licenza che comincia più avanti) oppure *Nessuna licenza installata*. Con la licenza perpetua: *Licenza perpetua: aggiornamenti inclusi fino al …* e, finiti gli aggiornamenti, *Licenza perpetua: questa versione resta utilizzabile per sempre; gli aggiornamenti sono terminati il …*.
- **Intestatario**, **Partita IVA**, **Altre società** coperte, **Validità** (*dal … al … compresi*, oppure *dal …, senza scadenza* per la licenza perpetua) e **Codice licenza**, con il tipo: *licenza annuale*, *licenza perpetua* o *licenza di prova*. Indica il codice quando chiedi assistenza.
- **Codice computer**: un codice come `4DC4-F2EA-71D7-F340` che identifica questo computer senza rivelare nulla di lui. Serve solo se l’assistenza te lo chiede.

#### Rinnovo, licenza di prova e scadenza

- **Rinnovo**: installa il nuovo file appena lo ricevi, anche prima della scadenza. JBJ continua a usare la licenza in corso e passa da solo alla nuova dal suo primo giorno di validità. Non serve riavviare JBJ e non serve accettare di nuovo il contratto.
- **Licenza di prova**: si installa come le altre, ha una durata breve e la finestra principale ricorda fino a quando vale.
- **Licenza perpetua e nuove versioni**: se installi una versione di JBJ uscita dopo la fine degli aggiornamenti, JBJ **si apre ma non elabora**, e in alto compare *Questa versione di JBJ non è coperta dalla licenza perpetua (aggiornamenti fino al …)*. Hai due strade: reinstallare una versione uscita entro quella data (continua a funzionare per sempre) oppure rinnovare gli aggiornamenti e installare il nuovo file di licenza. Gli Hot Folder si comportano come dopo una scadenza (vedi sotto).
- **Ultimi 30 giorni**: in alto nella finestra principale compare *La licenza scade il … (fra N giorni)*. Fai clic sull’avviso per aprire il pannello Licenza.
- **Dopo la scadenza** (o senza licenza) JBJ **si apre ma non elabora**:
  - puoi ancora aprire e analizzare i PDF, cambiare le impostazioni e leggere la guida, ma **Avvia** resta spento e in alto compare *Licenza scaduta il …*;
  - un PDF già in elaborazione viene completato;
  - gli **Hot Folder** sospendono l’elaborazione: i PDF restano in `IN` (non finiscono in `ERROR`), nella vista Hot Folder e nel menu dell’icona di stato compare *Elaborazione sospesa: licenza scaduta*, e in ogni cartella `IN` JBJ scrive il file **`JBJ - LICENZA NON ATTIVA.txt`**, così lo vede anche chi deposita i PDF da un altro computer. Appena installi una licenza valida il file sparisce e la coda riparte da sola.
- **Data del computer**: JBJ usa la data del computer e ricorda la più recente che ha visto, quindi spostare indietro l’orologio non prolunga la licenza. Se la data del computer è molto indietro, il pannello lo segnala: correggila nelle impostazioni di sistema.

---

## 4. Barra dei menu e scorciatoie da tastiera

La guida si apre dal menu **Aiuto › Guida di JBJ** o dal pulsante con il punto interrogativo nella barra degli strumenti. Nella finestra **Impostazioni**, il pulsante **?** in basso a destra la apre al capitolo della scheda visibile.

| Comando | macOS | Windows / Linux | Azione |
| :--- | :---: | :---: | :--- |
| **Informazioni su JBJ** (menu **JBJ**) | — | — | Mostra nome, versione e copyright di JBJ |
| **Licenza…** (menu **JBJ**) | — | — | Apre Impostazioni › Licenza: stato, intestatario, scadenza e installazione della licenza (vedi [Licenza](#38-licenza)) |
| **Impostazioni…** | `⌘,` | `Ctrl+,` | Apre o porta in primo piano la finestra Impostazioni |
| **Apri PDF…** | `⌘O` | `Ctrl+O` | Sceglie un PDF da analizzare |
| **Apri recenti** | — | — | Riapre uno degli ultimi 10 PDF aperti (con *Cancella menu* per svuotarlo) |
| **Salva come…** | `⇧⌘S` | `Ctrl+Shift+S` | Sceglie percorso e nome del PDF di uscita per il file aperto |
| **Avvia elaborazione** | `⌘R` | `Ctrl+R` | Avvia l’elaborazione del PDF analizzato |
| **Interrompi** | `⌘.` | `Ctrl+.` | Interrompe il lavoro in corso prima del salvataggio |
| **Guida di JBJ** | `⌘?` | `F1` | Apre questa guida (anche dal menu **Aiuto**) |
| **Contratto di licenza…** (menu **Aiuto**) | — | — | Mostra il contratto di licenza e la data in cui è stato accettato |
| **Cerca nella guida** | `⌘F` | `Ctrl+F` | Nella finestra della guida, porta il cursore nella ricerca |
| **Chiudi Impostazioni** | `Esc` o `⌘W` | `Esc` o `Ctrl+W` | Chiude la finestra Impostazioni (fuori da una cella in modifica) |
| **Menu Stampante** | — | — | Seleziona rapidamente la stampante attiva o apre *Gestisci stampanti…* |
| **Hot Folder…** (menu **Archivio**) | — | — | Apre la vista Hot Folder della finestra principale (vedi [capitolo 8](#8-hot-folder)) |
| **Mostra JBJ** (menu **Finestra**) | — | — | Riporta in primo piano la finestra principale nascosta o ridotta a icona mentre gli Hot Folder lavorano (la stessa voce è nel menu dell’icona di stato, vedi [Chiudere la finestra e uscire da JBJ](#86-chiudere-la-finestra-e-uscire-da-jbj)) |
| **Esci da JBJ** (menu **JBJ**) | `⌘Q` | `Ctrl+Q` | Chiude JBJ davvero. Chiudere solo la finestra, con un Hot Folder attivo, lascia JBJ al lavoro; un PDF in corso torna in `IN` |

Le voci di menu dipendenti dallo stato (*Apri recenti*, *Salva come…*, *Avvia elaborazione*, *Interrompi* e il cambio stampante) si attivano e disattivano automaticamente in base al documento aperto e allo stato dell’elaborazione.

Nella tabella **Stampanti** (*Impostazioni › Stampanti*):
- `↑` / `↓`: sposta la selezione tra le righe.
- `Invio`: apre la modifica del nome sulla riga selezionata (oppure conferma la cella in modifica).
- `Tab` / `Shift+Tab`: passa alla cella successiva/precedente della stessa riga.
- `Esc`: annulla la modifica della cella corrente.
- `Backspace` / `Canc`: rimuove la stampante selezionata (se ce n’è più di una).

---

## 5. Formati supportati, limiti noti e file di configurazione

- **Immagini al tratto in tinta piatta (`Separation`, `DeviceN` a un colorante)**: il valore 1 è la tinta piena e 0 la carta, come prevede lo standard PDF; JBJ le ricampiona rispettando questa regola, quindi bordi e angoli delle immagini ruotate restano carta e non si riempiono di tinta.
- **Compressioni supportate per immagini al tratto (1 bit)**: `FlateDecode` (ZIP), `LZWDecode`, dati non compressi, `CCITTFaxDecode` Group 4 (`K < 0`) e Group 3 1-D (`K = 0`), e `JBIG2Decode` senza perdita con l’opzione **JBIG2** attiva (vedi [Impostazioni Avanzate](#36-impostazioni-avanzate)). Il Group 3 è letto con o senza i codici di fine riga (i PDF di solito non li hanno) e anche con le righe allineate al byte (`EncodedByteAlign`).
- **Compressioni e formati non supportati**:
  - **Formati a 1 bit non supportati o trasformazioni con *shear* — pagina lasciata intatta al byte**: `JBIG2Decode` (con l’opzione **JBIG2** spenta, a simboli o a retino, o non elaborabile), `JPXDecode`, `DCTDecode` su immagini a 1 bit, stream CCITT con `K > 0`, Group 4 con `EncodedByteAlign true` o concatenati ad altri filtri, immagini a 1 bit con maschere di trasparenza (`/SMask`) o con maschere esplicite (`/Mask`) diverse dall’immagine (vedi sotto), immagini con 1 bit per componente in spazi colore a più canali (`DeviceRGB`, `DeviceCMYK`, `DeviceN`…, cioè più bit per pixel: le immagini a 1 bit con tavolozza `Indexed` restano supportate), nonché immagini trasformate con **inclinazione/deformazione non ortogonale (*shear*)**. Quando una pagina contiene almeno una di queste condizioni su un’immagine a 1 bit, per sicurezza JBJ lascia **l’intera pagina intatta al byte** (contenuti, risorse, Form e XObject condivisi inclusi, clonando automaticamente gli oggetti condivisi modificati dalle altre pagine) e avvisa espressamente sul numero di pagina sia in *Cosa farà JBJ* sia nel riepilogo finale.
  - **Bitmap con il bianco trasparente — supportate**: molti programmi d’impaginazione esportano le bitmap al tratto come immagine a 1 bit più una maschera esplicita (`/Mask`) con gli stessi pixel: il nero è opaco, il bianco lascia vedere quello che c’è sotto. Quando la maschera coincide pixel per pixel con l’inchiostro dell’immagine, JBJ elabora l’immagine come le altre (ricampionamento, *Retino blue noise*, *Inchiostro K*, *Converti in DeviceGray*) e ricostruisce la maschera dai nuovi pixel, così il bianco resta trasparente (anche nei fori del retino). Una maschera di dimensioni o forma diverse dall’immagine resta non supportata e la pagina viene lasciata intatta.
  - **Immagini in linea (`BI … EI`)**: eventuali bitmap incorporate come immagini in linea nello stream della pagina vengono sempre preservate byte per byte; JBJ le segnala in *Cosa farà JBJ* e nel riepilogo finale così l’operatore sa che non sono state ricampionate.
  - **Motivi a tassello (*TilingPattern*)**: JBJ esplora anche i motivi *TilingPattern* (`PatternType 1`, sia colorati sia *stencil* non colorati), ricampiona le eventuali bitmap al tratto (e in scala di grigi al tratto, nei motivi colorati) e ne clona automaticamente il flusso quando il motivo è condiviso con pagine o contesti intatti; nei motivi non colorati (`PaintType 2`), per conformità allo standard PDF, non inserisce operatori colore ma applica il ricampionamento e gli eventuali fori del *Retino blue noise*.
  - **Font Type 3, maschere morbide (`/SMask`) e annotazioni (`/AP`)**: eventuali immagini bitmap o in scala di grigi richiamate da glifi di font Type 3, maschere morbide `/SMask` o aspetti di annotazione restano intatte byte per byte e vengono conteggiate sia in *Cosa farà JBJ* sia nel riepilogo finale.
  - **PDF con firma digitale**: se il PDF sorgente contiene una firma digitale o marca temporale, JBJ avvisa in *Cosa farà JBJ*, nel riepilogo finale e in `jbj.log` che la copia elaborata non manterrà valida la firma (mentre l’originale firmato resta intatto).
  - **Formati non a 1 bit con *Grigi che sono tratto* attivo**: le immagini a colori o multicanale/tinte piatte (`DeviceRGB`, `DeviceCMYK`, `Separation`, ecc.) e le fotografie a tono continuo vengono ignorate, mentre le immagini in scala di grigi a 1 canale compresse in JPEG (`DCTDecode`) o `JPXDecode`, diverse da 8 bit (es. 4 bit) oppure con *shear* vengono lasciate intatte al byte e segnalate nel riepilogo.
  - **Pagine con un numero enorme di moduli annidati**: se una pagina richiama più di 100 000 moduli (Form XObject) o motivi, cosa che succede solo con file costruiti male, viene lasciata intatta al byte come le pagine illeggibili, invece di bloccare l’analisi.
  - **Dati danneggiati o illeggibili**: stream di pagina, Form o immagini corrotte/troncate non vengono mai saltati silenziosamente — bloccano subito il processo indicando la pagina con errore e nessun PDF viene salvato.
  - **Immagini troppo grandi per la memoria**: prima di elaborare un’immagine JBJ calcola quanta memoria le servirà, dalle dimensioni dichiarate nel PDF e da quelle che avrà alla risoluzione della stampante. Se supera la metà della RAM del computer (per esempio un’immagine minuscola stirata su un’area enorme, o un file costruito male), il lavoro si ferma con un messaggio che indica la pagina, invece di chiudere JBJ di colpo. Lo stesso vale per un’immagine o un contenuto di pagina che, decompresso, supererebbe 1 GB. Le immagini elaborate in parallelo restano insieme entro lo stesso limite.
- **Dimensione del PDF di uscita**: le immagini ricampionate e i contenuti di pagina riscritti vengono compressi senza perdita (CCITT Group 4 o Flate per le immagini a 1 bit, Flate per i contenuti di pagina). Le immagini sostituite o tolte e i contenuti di pagina vecchi non vengono più salvati nel file, a meno che non siano ancora usati da un’altra pagina. Se il PDF originale usa gli *object stream* (la compressione degli oggetti introdotta con PDF 1.5), anche il file elaborato li usa. Immagini e contenuti non modificati restano come sono. Nel PDF non viene aggiunto nient’altro: la differenza di dimensione dipende solo dai pixel delle immagini. Il file elaborato può risultare più grande anche quando le immagini vengono leggermente rimpicciolite: ricampionando un retino, i bordi dei punti diventano meno regolari e si comprimono peggio (per esempio circa +9 % su un libro a fumetti ridotto da 1206 a 1200 dpi con JBJ area coverage). Cresce di più quando la risoluzione della stampante aumenta molto il numero di pixel.
- **Form XObject condivisi e annidati**: se un Form XObject viene disegnato più volte con trasformazioni compatibili, JBJ ne elabora i pixel una sola volta (riportando il conteggio delle istanze condivise nel log); se invece le diverse istanze richiedono risoluzioni o rotazioni incompatibili, oppure la rimozione fuori taglio su una pagina e il mantenimento su un’altra, JBJ crea automaticamente varianti clonate per i soli usi interessati lasciando intatti gli altri usi e le annotazioni. Supporta l’annidamento fino a 24 livelli proteggendosi da riferimenti circolari.
- **PDF cifrati**: JBJ non elabora i PDF cifrati, nemmeno quelli che si aprono senza password (per esempio quelli con la sola password del proprietario, che limita stampa o modifica). Il file viene rifiutato già all’apertura e non viene mai modificato.
- **File delle impostazioni (`settings.json`)**: salvato in formato JSON nella cartella di configurazione dell’app del sistema operativo mediante scrittura atomica. Legge anche i file `settings.json` della vecchia versione Java ignorando le chiavi dismesse e riportando automaticamente eventuali valori fuori scala entro i limiti sicuri. Ogni impostazione viene letta per conto suo: se una sola ha un valore non valido, torna al predefinito solo quella e le altre (stampanti, valore K…) restano come le avevi. Se il file non si legge affatto, JBJ riparte dai valori predefiniti. In entrambi i casi all’avvio compare un avviso in rosso sotto la barra degli strumenti (clicca per chiuderlo) e il file originale viene copiato accanto come `settings-damaged-<numero>.json` prima di essere sovrascritto; il percorso della copia compare passando il puntatore sull’avviso.

---

## 6. Messaggi di errore e risoluzione dei problemi

| Messaggio nell’app | Causa probabile | Cosa fare |
| :--- | :--- | :--- |
| **Questo PDF è cifrato: JBJ non elabora i PDF cifrati, anche quando si aprono senza password.** | Il PDF ha una crittografia attiva, anche solo per limitare stampa o modifica. | Rimuovi la protezione/password dal PDF prima di aprirlo in JBJ. |
| **Questo PDF non si può leggere: forse è danneggiato o non è un PDF.** | File corrotto, troncato o non valido. | Verifica che il file si apra correttamente in un lettore PDF o riesportalo. |
| **Questo PDF non contiene pagine.** | Struttura pagine vuota o non valida. | Controlla il documento sorgente prima della prestampa. |
| **Il file di destinazione è l’originale: scegli un altro nome con «Cambia…».** | Il percorso scelto coincide con il PDF di ingresso. | Premi **Cambia…** e scegli un nome diverso o un’altra cartella. |
| **Errore: la pagina N non è leggibile o contiene un errore. Elaborazione bloccata.** / **Errore nella pagina N: contenuto non leggibile o danneggiato. Nessun PDF salvato (dettagli nel registro).** | Content stream della pagina o di un Form XObject sintatticamente non valido, troncato, con stream compresso corrotto o risorsa mancante. | Apri il diario (`jbj.log`) da **Impostazioni › Avanzate** e rigenera la pagina dal software di impaginazione. |
| **Nella pagina N c’è un’immagine troppo grande per la memoria di questo computer. Nessun PDF salvato (dettagli nel registro).** | L’immagine, una volta ricampionata ai DPI della stampante, richiederebbe più della metà della RAM del computer, oppure i suoi dati decompressi supererebbero 1 GB. Di solito è un’immagine piccola stirata su un’area enorme o un PDF costruito male. | Controlla l’immagine alla pagina indicata (dimensioni e scala nell’impaginato) e riesporta il PDF; in `jbj.log` trovi le dimensioni in pixel e la memoria stimata. |
| **Errore nella pagina N: un’immagine è danneggiata o non leggibile. Nessun PDF salvato (dettagli nel registro).** / **JBJ non è riuscito a elaborare un’immagine…** | Stream immagine corrotto, troncato o con parametri CCITT incoerenti alla pagina indicata. | Verifica o riesporta l’immagine alla pagina indicata; i dettagli tecnici sono in `jbj.log` (**Impostazioni › Avanzate**). |
| **JBJ non è riuscito ad aggiornare una pagina. Trovi i dettagli nel registro.** | Errore strutturale o di auto-verifica pre-salvataggio durante la riscrittura di una pagina o di un Form. | Consulta `jbj.log` in **Impostazioni › Avanzate** e rigenera la pagina dal software di impaginazione. |
| **Verifica di conformità non superata nella pagina N: testi, balloon o elementi sovrapposti risultano alterati o spostati. Nessun PDF salvato.** | Il Controllo 1 di conformità ha rilevato differenze su testi, balloon bianchi coprenti, filetti, maschere di ritaglio, font o immagini a colori, oppure inchiostro di una bitmap sulla carta bianca confermato a 1200 dpi, nella pagina N. | Controlla `jbj.log` da **Impostazioni › Avanzate** oppure attiva **Debug** e riesegui il lavoro per ispezionare `Page_<n>_conformita_orig.tif`, `Page_<n>_conformita_out.tif` e `Page_<n>_conformita_diff.tif` in `<nome_output>_jbj_debug/`. |
| **Verifica di conformità non superata nella pagina N: l’immagine ricampionata non combacia con l’originale per posizione o orientamento. Nessun PDF salvato.** | Il Controllo 2 di conformità ha rilevato che l’immagine reinserita nella pagina N è spostata, invertita, specchiata, ruotata, illeggibile, vuota, troncata, coperta da un riquadro o ha perso il suo colore. | Controlla `jbj.log` da **Impostazioni › Avanzate** oppure attiva **Debug** e riesegui il lavoro per ispezionare `Page_<n>_conformita_*.tif` (`orig`, `out`, `diff`) in `<nome_output>_jbj_debug/`. |
| **Controllo finale non superato nella pagina N: il PDF scritto non corrisponde all’originale (un’immagine risulta spostata, mancante o con colore cambiato). Nessun PDF salvato (dettagli nel registro).** | Il controllo finale del file scritto (sempre attivo) ha trovato nella pagina N un’immagine spostata, sparita, a una risoluzione diversa da quella della stampante, invertita o con un colore cambiato senza che un’impostazione lo chiedesse. È un errore interno di JBJ, non del PDF sorgente. | Apri `jbj.log` da **Impostazioni › Avanzate** (la riga *structural audit FAILED* descrive l’immagine) e segnala il caso conservando il PDF originale. |
| **Controllo finale non superato nella pagina N: un’immagine ricampionata manca, è coperta o è danneggiata nel nuovo PDF. Nessun PDF salvato (dettagli nel registro).** | Il controllo di presenza (sempre attivo con *Verifica conformità* spenta) ha trovato nella pagina N un’immagine ricampionata assente, nascosta sotto un oggetto opaco, vuota, invertita, diversa dall’originale o con una parte sparita. È un errore interno di JBJ, non del PDF sorgente. | Apri `jbj.log` da **Impostazioni › Avanzate** (la riga *presence check FAILED* descrive l’immagine); con **Debug** attivo trovi `Page_<n>_presenza_orig.tif`, `_out.tif` e `_diff.tif` in `<nome_output>_jbj_debug/`. Segnala il caso conservando il PDF originale. |
| **Impossibile eseguire il controllo finale delle immagini. Nessun PDF salvato (dettagli nel registro).** | Errore interno durante il controllo di presenza (rilettura dell’originale o disegno delle pagine). | Consulta `jbj.log` e controlla l’integrità del PDF sorgente; segnala il caso conservando il PDF originale. |
| **Controllo finale non superato: il PDF scritto non si rilegge correttamente. Nessun PDF salvato (dettagli nel registro).** | Il file appena scritto non si rilegge (struttura PDF o contenuto di pagina non validi). | Consulta `jbj.log` e segnala il caso conservando il PDF originale. |
| **Verifica di conformità non superata nella pagina N: un’immagine da togliere perché fuori taglio ha anche parti stampate dentro il formato di taglio. Nessun PDF salvato.** | Il Controllo 3 ha trovato che un’immagine tolta perché fuori dal formato di taglio stampa qualcosa anche dentro il formato (entro la tolleranza di 1,5 pt), nella pagina N. | Spegni **Togli immagini fuori taglio** e riesegui il lavoro, oppure correggi l’impaginazione. Con **Debug** attivo, `Page_<n>_conformita_*.tif` mostrano la pagina con e senza l’immagine. |
| **Impossibile eseguire la verifica di conformità. Nessun PDF salvato (dettagli nel registro).** | Errore interno di serializzazione o rasterizzazione durante la verifica di conformità prima del salvataggio. | Apri il diario (`jbj.log`) da **Impostazioni › Avanzate** per verificare il dettaglio dell’errore e controlla l’integrità del PDF sorgente. |
| **Spazio su disco insufficiente: servono circa N MB/GB, liberi M MB/GB.** | Il volume della cartella di destinazione non ha spazio per il PDF elaborato. | Libera spazio oppure usa **Cambia…** per salvare su un altro disco. |
| **Impossibile salvare il PDF. Controlla lo spazio libero e scegli una cartella in cui puoi scrivere.** | Permessi di scrittura mancanti nella cartella di destinazione, oppure il disco si è riempito durante il salvataggio. | Usa **Cambia…** per salvare in un’altra cartella o libera spazio. |
| **Le impostazioni salvate non si potevano leggere / Alcune impostazioni salvate non erano valide…** *(avviso all’avvio)* | Il file `settings.json` è danneggiato o contiene valori non validi (per esempio modificato a mano). | Controlla stampanti e opzioni nelle Impostazioni; la copia del file originale è indicata passando il puntatore sull’avviso. |
| **C’è già un’elaborazione in corso.** | Un altro lavoro non ha ancora finito o è in fase di arresto. | Attendi il termine o la conferma di interruzione prima di riavviare. |
| **Impossibile salvare le impostazioni / mostrare il registro.** | Permessi mancanti sulla cartella di configurazione o dei log dell’utente. | Verifica i permessi della cartella applicativa nel sistema operativo. |
| **Un Hot Folder sta elaborando «file.pdf»: Avvia tornerà disponibile al termine.** / **PDF in coda negli Hot Folder: N. Avvia tornerà disponibile quando la coda sarà vuota.** | JBJ elabora un PDF alla volta e, mentre gli Hot Folder lavorano o hanno PDF in coda, il lavoro manuale aspetta. | Aspetta che la coda si svuoti, oppure premi **Pausa coda**: l’Hot Folder finisce il PDF in corso, non ne prende altri e **Avvia** torna disponibile. Vedi [Una coda sola, un PDF alla volta](#83-una-coda-sola-un-pdf-alla-volta). |
| **Cartella non trovata** / **Impossibile scrivere nella cartella** / **La cartella coincide o è dentro un altro Hot Folder** *(nella vista Hot Folder, scritto in arancione sotto il nome)* | La cartella principale dell’Hot Folder non c’è più (per esempio un disco di rete scollegato), JBJ non può scrivervi, oppure è la stessa di un altro Hot Folder o ne contiene una (in questo caso JBJ spegne l’Hot Folder in più). | Ricollega il disco, correggi i permessi oppure scegli un’altra cartella con **Cambia cartella…**. Se era spento, riaccendilo. Vedi [Le opzioni di un Hot Folder](#85-le-opzioni-di-un-hot-folder). |

---

## 7. Consigli finali

Se il **moiré persiste dopo il ricampionamento** e hai verificato che i DPI orizzontali e verticali scelti in JBJ corrispondano alla risoluzione nativa della macchina da stampa, fai una prova sulla stessa pagina, cambiando un’impostazione alla volta.

1. **Attiva «Converti in DeviceGray» in JBJ e rigenera il PDF.** Il RIP potrebbe trattare un’immagine CMYK come quadricromia anche quando ciano, magenta e giallo valgono tutti zero.
2. **Controlla i filtri della macchina.** Disattiva, se presenti, il miglioramento automatico delle immagini, l’accentuazione dei contorni e il miglioramento delle linee sottili. Possono modificare la bitmap già ricampionata.
3. **Prova un altro motore RIP.** Se la coda usa APPE (Adobe PDF Print Engine) e il RIP offre la scelta, stampa la stessa pagina con CPSI (Configurable PostScript Interpreter) e confronta il risultato. [Documentazione Fiery sui due motori](https://help.fiery.com/cws/FieryXF/7.2_cws_6.7/en-us/GUID-9E9AF1D3-05C6-4DA2-8E09-35084584642C.html)

---

## 8. Hot Folder

### 8.1 Che cosa sono gli Hot Folder

Un **Hot Folder** è una cartella controllata da JBJ per lavorare **senza presidio**. Tu copi un PDF nella sua cartella `IN`. JBJ lo elabora con le opzioni di quel Hot Folder e mette il risultato nella cartella giusta. Non devi aprire il PDF e non devi premere **Avvia**.

Puoi avere **uno o più Hot Folder**. Ognuno ha le sue opzioni, indipendenti dalle impostazioni del lavoro manuale e dagli altri Hot Folder:

- stampante;
- ricampionamento (algoritmo, dithering, anti-aliasing, black lift);
- neri pieni (*Retino blue noise*, *Inchiostro K*, *Valore K*) e *Converti in DeviceGray*;
- *Togli immagini fuori taglio* e *Grigi che sono tratto*;
- *Verifica conformità* e *Debug*;
- un **prefisso** facoltativo per il nome del file. Se lo lasci vuoto, il PDF elaborato ha lo stesso nome dell’originale.

### 8.2 Le cartelle IN, OUT, DONE, WARNING ed ERROR

Quando scegli la cartella principale di un Hot Folder, JBJ crea al suo interno cinque sottocartelle e le tiene in ordine. Non rinominarle e non cancellarle.

| Cartella | Che cosa ci trovi |
| :--- | :--- |
| `IN` | Qui **copi i PDF da elaborare**. JBJ aspetta che la copia sia finita: il file deve restare uguale (dimensione e data) per circa 1,5 secondi. Poi lo prende in lavorazione. |
| `OUT` | Solo i PDF **pronti per la stampa, senza anomalie**. Sono i PDF elaborati. Se non c’era niente da cambiare, è una copia dell’originale, identica al byte. |
| `DONE` | Gli **originali** già elaborati, archiviati. |
| `WARNING` | Il PDF elaborato **più un file `.log`** con l’elenco di ciò che devi controllare. Nulla va in `OUT`. L’originale va in `DONE`. |
| `ERROR` | Il PDF **originale più un file `.log`** con il motivo, in parole semplici, e i dettagli tecnici. Nulla va in `OUT`. |

#### Quando un PDF finisce in WARNING

Il PDF è stato elaborato, ma va guardato prima di stamparlo. Il file `.log` accanto elenca che cosa controllare:

- pagine lasciate intatte perché contengono un formato a 1 bit non supportato (per esempio `JBIG2` con l’opzione **JBIG2** spenta);
- pagine il cui contenuto non si legge, lasciate intatte;
- immagini lasciate com’erano;
- immagini in linea;
- bitmap nei font Type 3 o nelle maschere, che JBJ non può modificare;
- pagine in cui il controllo di presenza non ha potuto verificare un’immagine ricampionata.

Sono le stesse segnalazioni che nel lavoro manuale compaiono nell’elenco arancione (vedi [Flusso di lavoro in 5 passi](#flusso-di-lavoro-in-5-passi), punto 5). Il file `.log` si apre con qualsiasi editor di testo.

#### Quando un PDF finisce in ERROR

JBJ non è riuscito a elaborare il PDF: per esempio è cifrato, è danneggiato o ha un’immagine illeggibile. Il PDF originale resta in `ERROR`, intatto, insieme a un `.log` con la causa. Correggi il file o riesportalo, poi copialo di nuovo in `IN`.

#### La cartella di lavoro nascosta

Dentro `IN` c’è una cartella nascosta, `IN/.jbj_processing`. JBJ ci tiene il PDF mentre lo elabora. **Non toccarla.** Se JBJ si chiude all’improvviso o manca la corrente, al riavvio rimette il PDF in `IN` e ricomincia da capo. Nessun file a metà finisce in `OUT`.

#### Mai sovrascrivere

JBJ non sovrascrive mai un file che esiste già. Se in una cartella c’è già `Libro.pdf`, il nuovo diventa `Libro (2).pdf`, poi `Libro (3).pdf` e così via. In `WARNING` e in `ERROR` il PDF e il suo `.log` hanno sempre lo stesso numero: `Libro (2).pdf` va con `Libro (2).log`.

Con **Debug** attivo, la cartella `_jbj_debug` del lavoro viene messa accanto al PDF in `DONE`, `WARNING` o `ERROR`, mai in `OUT`.

### 8.3 Una coda sola, un PDF alla volta

JBJ elabora **un solo PDF alla volta**, anche con più Hot Folder. I PDF vanno in coda **nell’ordine in cui arrivano** (il primo arrivato è il primo elaborato) e la coda è unica per tutti gli Hot Folder. Così un lavoro non usa mai più memoria del computer di quella prevista per un singolo PDF.

**Mentre gli Hot Folder lavorano, il lavoro manuale è bloccato.** Gli Hot Folder sono al lavoro quando stanno elaborando un PDF e anche quando ci sono PDF in coda, compresi quelli che si stanno ancora copiando in `IN`. Il lavoro manuale non passa mai davanti ai PDF in coda: **Avvia** (anche da menu e con `⌘R` / `Ctrl+R`) torna disponibile solo quando la coda è vuota.

Che cosa succede in pratica:

- **Un Hot Folder sta elaborando**: **Avvia** è spento e sotto compare «Un Hot Folder sta elaborando «file.pdf»: Avvia tornerà disponibile al termine.».
- **Ci sono PDF in coda** (per esempio tra un PDF e il successivo): **Avvia** resta spento e compare «PDF in coda negli Hot Folder: 3. Avvia tornerà disponibile quando la coda sarà vuota.».
- **Ti serve subito un lavoro manuale**: scegli **Pausa coda** (nel messaggio, nella vista Hot Folder o nel menu dell’icona di stato). L’Hot Folder finisce il PDF in corso e non ne prende altri; appena ha finito, **Avvia** torna disponibile. I PDF in coda restano in `IN`, nel loro ordine. Con **Riprendi coda** gli Hot Folder ripartono.
- **Hai un lavoro manuale in corso**: gli Hot Folder aspettano. I PDF restano in `IN` e vengono presi alla fine del lavoro.

### 8.4 La finestra degli Hot Folder

Nella barra degli strumenti trovi un interruttore a due posizioni: **Manuale** e **Hot Folder**.

#### Vista Manuale

Il lavoro manuale funziona come descritto nel capitolo 1. In fondo all’area di lavoro compare la scheda **Hot Folder**, se ne hai almeno uno. Per ogni Hot Folder mostra:

- l’interruttore per accenderlo o spegnerlo;
- la stampante scelta;
- i contatori **n in coda**, **n WARNING** e **n ERROR**. Cliccando un contatore si apre la cartella corrispondente.

Se un Hot Folder sta lavorando, la scheda mostra anche la **barra di avanzamento** del PDF in corso, con nome del file, fase e tempo residuo. Così segui il lavoro anche senza passare alla vista Hot Folder.

#### Vista Hot Folder

- **Barra laterale**: in alto **Attività**, poi l’elenco dei tuoi Hot Folder. Sotto ogni nome una seconda riga dice lo stato: la stampante quando è attivo, *Disattivato* quando è spento, oppure il problema in arancione (per esempio *Cartella non trovata*). Un numero rosso o arancione segnala i file in `ERROR` o in `WARNING`; un pallino rosso indica che quell’Hot Folder sta elaborando un PDF.
  - **`+`** crea un nuovo Hot Folder con le opzioni che hai in quel momento e ti chiede subito la cartella principale.
  - **`−`** toglie dall’elenco l’Hot Folder selezionato. Le cartelle e i file sul disco restano dove sono.
- **Attività** (scegli *Attività* nella barra laterale): cosa stanno facendo tutti gli Hot Folder.
  - **In lavorazione**: il PDF in corso con barra di avanzamento ed elenco delle fasi.
  - **Coda**: i PDF in attesa, nell’ordine in cui verranno elaborati.
  - **Attività recente**: gli ultimi 50 risultati da quando hai aperto JBJ (**Accettato → OUT**, **Avviso → WARNING**, **Errore → ERROR**), ognuno con **Mostra PDF** e, per avvisi ed errori, **Apri log**. **Pulisci** svuota l’elenco; i file sul disco non cambiano.
- **Un Hot Folder** (scegline uno nella barra laterale):
  - in alto il **nome**, il **percorso** (cliccalo per aprire la cartella) e l’interruttore **Attivo**;
  - il riquadro **Cartelle** mostra il percorso dei PDF da sinistra a destra: `IN` (quanti PDF aspettano), **In lavorazione** (il PDF di questo Hot Folder in corso, con la barra) e l’**esito**: `OUT` pronti per la stampa, `WARNING` da controllare, `ERROR` non elaborati, e sotto, separata, `DONE`, l’archivio degli originali elaborati. Ogni voce mostra quanti file contiene: cliccala per aprire quella cartella. `WARNING` diventa arancione ed `ERROR` rosso quando contengono file. In una finestra stretta il percorso si dispone dall’alto in basso;
  - sotto, tutte le **opzioni** di quell’Hot Folder, divise in gruppi come nelle Impostazioni (vedi il paragrafo successivo).

Nella barra degli strumenti di questa vista ci sono due pulsanti:

- **Pausa coda** / **Riprendi coda**: ferma o fa ripartire gli Hot Folder. Il PDF già in corso finisce. Senza nessun Hot Folder attivo il pulsante è spento.
- **Interrompi**: ferma subito il PDF in corso, lo rimette in `IN` e mette in pausa la coda. Per ripartire premi **Riprendi coda**.

Il pulsante **?** della barra degli strumenti, in questa vista, apre direttamente questo capitolo.

### 8.5 Le opzioni di un Hot Folder

Le opzioni dell’Hot Folder selezionato sono nell’area principale, sotto il riquadro **Cartelle**, divise in gruppi: **Generale**, **Ricampionamento**, **Neri pieni**, **Pagina**, **Conformità** e **Avanzate**. Hanno lo stesso significato di quelle descritte nel capitolo 3. Nel gruppo **Generale** trovi in più:

- **Nome**: come appare nell’elenco;
- **Cartella** e **Cambia cartella…**: la cartella principale che contiene `IN`, `OUT`, `DONE`, `WARNING` ed `ERROR`;
- **Prefisso file** (facoltativo): se lo scrivi, JBJ lo aggiunge davanti al nome dei PDF in `OUT` e in `WARNING`. Vuoto significa stesso nome dell’originale;
- **Stampante**.

Nel gruppo **Avanzate** trovi **JBIG2** e **Debug**, come in Impostazioni › Avanzate.

L’interruttore **Attivo**, in alto accanto al nome, resta spento finché non scegli una cartella.

Regole da ricordare:

- **Le modifiche valgono dal PDF successivo.** Il PDF già in lavorazione continua con le opzioni con cui è partito.
- **Puoi modificare un Hot Folder anche durante un lavoro manuale.** Le impostazioni del lavoro manuale invece restano bloccate mentre lavora.
- **Ripristina** (le opzioni del lavoro manuale) **non cancella gli Hot Folder**.
- Se la stampante dell’Hot Folder viene tolta dall’elenco delle stampanti, l’Hot Folder conserva il nome e le risoluzioni che aveva.

#### Quando una cartella ha un problema

Se c’è un problema, nel riquadro **Cartelle** compare un messaggio con l’azione per risolverlo, e nella barra laterale il problema è scritto in arancione sotto il nome:

- **Nessuna cartella scelta**: scegli la cartella principale con **Scegli cartella…** o **Cambia cartella…**.
- **Cartella non trovata**: per esempio un disco di rete scollegato o una cartella spostata. Ricollega il disco o scegli un’altra cartella.
- **Impossibile scrivere nella cartella**: JBJ non ha i permessi per creare file lì. Scegli un’altra cartella o correggi i permessi.
- **La cartella coincide o è dentro un altro Hot Folder**: due Hot Folder non possono usare la stessa cartella principale, né una dentro l’altra. JBJ **spegne** quello in più. Scegli una cartella diversa e riaccendilo.

Quando il problema è risolto, JBJ riprende da solo il controllo della cartella.

### 8.6 Chiudere la finestra e uscire da JBJ

**Chiudere la finestra non spegne gli Hot Folder.** Finché almeno un Hot Folder è attivo, JBJ mostra una piccola **icona di stato** e continua a lavorare anche a finestra chiusa:

- **macOS**: l’icona di JBJ compare **in alto, nella barra dei menu**, accanto all’orologio. Chiudendo la finestra JBJ esce dal Dock e resta solo lì. Clicca l’icona per aprire il suo menu.
- **Windows**: l’icona compare **in basso a destra, nell’area di notifica** accanto all’orologio (se non la vedi, apri la freccia `^` delle icone nascoste). Chiudendo la finestra resta solo l’icona. **Doppio clic** sull’icona per riaprire la finestra; **clic con il tasto destro** per il menu.
- **Linux**: l’icona compare nel pannello quando l’ambiente desktop mostra le icone di stato (per esempio KDE, Xfce, Cinnamon; su GNOME serve l’estensione *AppIndicator*). Poiché non tutti i desktop mostrano queste icone, su Linux chiudendo la finestra JBJ la **riduce a icona** nella barra delle applicazioni, così resta sempre raggiungibile.

Passando il puntatore sull’icona vedi in breve cosa sta facendo JBJ. Il **menu dell’icona di stato** ti permette di seguire e guidare gli Hot Folder senza aprire la finestra:

- **Stato** (in alto, in grigio): il PDF in lavorazione con la percentuale, per esempio *In lavorazione: Libro.pdf · 42 %*, che si aggiorna anche a menu aperto. Quando non c’è nulla in corso compare *Nessun PDF in lavorazione*, *Coda in pausa* oppure *In attesa del lavoro manuale*. Sotto, se ci sono PDF che aspettano, *In coda: 3 PDF*.
- **Avvisi**: una riga con `⚠︎` per ogni Hot Folder attivo che ha un problema, per esempio *⚠︎ Indigo: Cartella non trovata* (un disco di rete scollegato). Cliccala per aprire la vista Hot Folder e risolverlo (vedi [Le opzioni di un Hot Folder](#85-le-opzioni-di-un-hot-folder)).
- **Pausa coda** / **Riprendi coda**: come il pulsante della vista Hot Folder. In pausa il PDF in corso viene finito, ma gli altri restano in `IN`.
- **Interrompi «file»**: ferma subito il PDF in corso, lo rimette in `IN` e mette la coda in pausa. Usa **Riprendi coda** per ripartire. Se non c’è nulla in corso la voce è disattivata.
- **Apri cartella**: un sottomenu per ogni Hot Folder attivo, con le sue cartelle `IN`, `OUT`, `WARNING`, `ERROR` e `DONE` e, tra parentesi, quanti PDF contengono. Sceglierne una la apre nel Finder (in Esplora file su Windows). Se la cartella principale non è raggiungibile, le sue voci sono disattivate.
- **Mostra JBJ** riapre la finestra (su macOS JBJ torna anche nel Dock); **Esci da JBJ** chiude il programma.

Se nessun Hot Folder è attivo, l’icona non c’è e chiudere la finestra chiude JBJ come sempre.

Per **uscire davvero** da JBJ:

- dal menu dell’icona di stato: **Esci da JBJ**;
- macOS: **JBJ › Esci da JBJ** (`⌘Q`);
- Windows e Linux: **JBJ › Esci da JBJ** (`Ctrl+Q`).

Se in quel momento JBJ sta elaborando un PDF, lo ferma, lo rimette in `IN` e lo riprende alla prossima apertura. Non ti resta mai un file a metà in `OUT`.

Dal menu **Archivio › Hot Folder…** vai direttamente alla vista Hot Folder; **Finestra › Mostra JBJ** riporta in primo piano la finestra.

### 8.7 Dischi di rete

Gli Hot Folder funzionano anche su cartelle di rete (SMB, NAS). JBJ controlla le cartelle circa una volta al secondo. Per evitare problemi:

- aspetta che la copia di un PDF sia finita prima di fare altro: JBJ lo prende solo quando non cambia più;
- non aprire i file in `IN` con altri programmi;
- se il RIP legge da `OUT`, lascia **solo** `OUT` al RIP: non metterci altri file a mano.

### 8.8 Consigli pratici

- Crea **un Hot Folder per ogni stampante o configurazione di macchina** (per esempio uno per la 1200 dpi e uno per la 812,8 dpi), con il nome della macchina.
- **Controlla `WARNING` e `ERROR` ogni giorno.** I PDF lì dentro non sono andati in `OUT`: qualcuno deve guardarli.
- Se un PDF è in `ERROR`, leggi il `.log`: la prima riga spiega il motivo. Dopo la correzione, copia il PDF di nuovo in `IN`.
- Prova le opzioni di un nuovo Hot Folder con un PDF di prova, poi controlla il risultato in `OUT` prima di mandarlo alla macchina.
- Svuota ogni tanto `DONE`: contiene gli originali e può occupare molto spazio.
