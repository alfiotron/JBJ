# Guida utente in PDF

`docs/Guida_utente_JBJ.pdf` (italiano, da `GUIDA_UTENTE.md`) e `docs/JBJ_User_Guide.pdf`
(inglese, da `USER_GUIDE.md`) sono le guide impaginate: A4, copertina, indice con i numeri di
pagina, segnalibri, screenshot. Dopo ogni modifica di una guida rigenera i PDF.

```sh
npm run guide:pdf                        # entrambe le lingue (macOS: WebKit tramite Swift)
node scripts/guide-pdf/build.mjs --lang=en
swift scripts/guide-pdf/check-layout.swift docs/JBJ_User_Guide.pdf   # ultima riga di ogni pagina
```

Le guide viaggiano con gli installer: dentro il DMG (`scripts/install-mac.mjs`), negli artifact
di Windows e Linux (`installers.yml`) e installate con l'app come risorse (`bundle.resources` in
`tauri.conf.json`).

Regole di impaginazione (WebKit ignora `break-inside` sulle righe di tabella e `break-after` sui
titoli): le tabelle diventano righe a griglia che non si spezzano mai tra due pagine, ogni titolo
porta con sé uno spazio riservato per il testo che lo segue, più titoli di fila restano insieme e
un titolo seguito da una figura va a pagina nuova insieme alla figura. `check-layout.swift` stampa l'ultima riga di ogni pagina:
nessuna deve essere un titolo.

Il generatore è `scripts/guide-pdf/build.mjs` (Markdown → HTML, posizione e didascalie delle
figure nella tabella `FIGURES`) con `scripts/guide-pdf/render.swift` (stampa A4 con WebKit, numeri
di pagina, segnalibri). `scripts/guide-pdf/pages-to-png.swift in.pdf cartella 1 2 3` trasforma
alcune pagine in PNG per controllarle a occhio. Il capitolo 9 (licenze di terze parti) resta solo
nella guida dentro l'app: il PDF lo indica in fondo.

## Screenshot (`img/it`, `img/en`)

Sono presi dall'anteprima dell'interfaccia nel browser, in tema chiaro, alle dimensioni reali
delle finestre, con scala 2×, una serie per lingua con gli stessi nomi di file:

1. `npx vite --port 1460` e apri `http://127.0.0.1:1460/scripts/guide-pdf/prep.html` (anteprima
   in italiano; `?lang=en` in inglese; `&hot` aggiunge due Hot Folder di esempio).
2. Finestra principale (1060 × 700, oppure 1060 × 900 per le schermate con il PDF aperto):
   `index.html` → **Apri PDF** apre il PDF di esempio, **Avvia** simula il lavoro (circa 8 s).
   Hot Folder: prima `prep.html?hot`, poi `index.html?demo` e la scheda **Hot Folder**.
3. Impostazioni (660 × 470): `settings.html?pane=general|printers|resample|blacks|advanced|licence`.
4. Avvio (640 × 400) `splash.html`, contratto (760 × 640) `eula.html`, guida (1000 × 720)
   `guide.html?section=primi-passi`.

Dopo un clic aspetta qualche secondo prima dello scatto, così sparisce l'evidenziazione dello
strumento di automazione. I nomi dei file di esempio sono neutri (nessun titolo reale).
