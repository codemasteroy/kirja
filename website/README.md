# kirja — Verkkosivusto

Staattinen, nollakäännöksen (zero-build) verkkosivusto `kirja`-projektille. Ei Node-riippuvuuksia, fontit omalla palvelimella (`assets/fonts/`, SIL OFL 1.1), ei seurantaskriptejä.

## Sivut

| URL | Tiedosto | Sisältö |
|---|---|---|
| `/` | `index.html` | Esittely, kuvakaappaukset, takeet, ominaisuuksien nostot, soveltuvuus, UKK |
| `/ominaisuudet` | `ominaisuudet.html` | Kaikki ominaisuudet, pikanäppäimet, takeet tarkemmin |
| `/ai` | `ai.html` | MCP-palvelin, käyttötilat, ohjeet avustajittain (Claude, Codex, Gemini, Cursor, LM Studio), Claude-lisäosa |
| `/lataa` | `lataa.html` | Lataukset, ensimmäinen tosite, allekirjoitus, CLI-pikaopas |
| `/tappio-kirjanpito` | `tappio-kirjanpito.html` | Siirtyminen Tappiosta (`.tlk`) |
| `/yhdistyksen-kirjanpito` | `yhdistyksen-kirjanpito.html` | Yhdistyksen kirjanpito |
| `/toiminimen-kirjanpito` | `toiminimen-kirjanpito.html` | Toiminimen kirjanpito |
| `/taloyhtion-kirjanpito` | `taloyhtion-kirjanpito.html` | Pienen taloyhtiön kirjanpito |
| `/osakeyhtion-kirjanpito` | `osakeyhtion-kirjanpito.html` | Pienen osakeyhtiön kirjanpito |
| `/vuokranantajan-kirjanpito` | `vuokranantajan-kirjanpito.html` | Yksityisen vuokranantajan kirjanpito |

Sivut ovat käsin kirjoitettuja staattisia HTML-tiedostoja (ei rakennusvaihetta), joten yläpalkki ja alatunniste on kopioitu jokaiselle sivulle: päivitä ne kaikilla sivuilla. Kohderyhmäsivuilla on lakisääteisiä euro- ja aikarajoja (kevennetty tilinpito, toiminimen ja tilintarkastuksen rajat, rakenteinen tilinpäätös, säilytysajat): tarkista ne vuosittain. Cloudflare tarjoaa `ai.html`-tiedoston osoitteessa `/ai`. Lisää uusi sivu myös `sitemap.xml`-tiedostoon ja päivitä `?v=`-välimuistitunniste (`styles.css`, `app.js`, `assets/icons.svg`), kun muutat niitä.

Sivusto esittelee ensisijaisesti työpöytäsovelluksen; komentorivi on sivuosassa (`/lataa#komentorivi`). Etusivun päiväkirjan luvut ovat `kirja report --type paivakirja` -tulosteesta keksitylle yritykselle (tammikuu, sama aineisto kuin kuvakaappauksissa). Jos muutat niitä, tuota raportti uudelleen. `journal-voucher.png` ja `draft-review.png` on rajattu kuvista `02-journal.png` ja `05-drafts-mcp.png`.

Sivut näyttävät kuvakaappauksista WebP-versiot (`<nimi>-800.webp`, `-1200.webp` ja `-1760.webp`, laatu 85); PNG on varakuva ja suurennoksen lähde. Kun vaihdat PNG-kuvan, tee WebP-versiot uudelleen ja päivitä kuvien `?v=`. Jakokuva on `assets/og-image.png` (1200 × 630), ja `favicon.ico` sekä `assets/apple-touch-icon.png` on tehty `assets/favicon.svg`-tiedostosta.

Sivuston esittelee Sentti, kirjan maskotti. Kuvat ovat kansiossa `assets/sentti/`: `sentti.svg` (kolikko, tervehdys), `sentti-esittelee.svg` (osoittaa kuvakaappausta), `sentti-tasmaa.svg` (juhlii) ja `sentti-ilta.svg` (tumma tila). Teksti on aina HTML:ssä puhekuplassa (`.bubble`), ei kuvassa. Kun muutat kuvaa, päivitä sen `?v=`.

## Paikallinen esikatselu

```bash
python3 -m http.server 8080 --directory website
```

Avaa selaimessa `http://localhost:8080`. Pelkkä `http.server` ei tunne siistejä osoitteita, joten alasivut avautuvat sillä muodossa `http://localhost:8080/ai.html`. Cloudflaren `wrangler dev` (kansiossa `website`) toimii kuten tuotanto.

## Julkaisu Cloudflareen

### Vaihtoehto A: Cloudflare Pages (suositeltu Git-integraatio)

1. Avaa Cloudflare Dashboard → **Workers & Pages** → **Create** → **Pages** → **Connect to Git**.
2. Valitse repositorio `codemasteroy/kirja`.
3. Aseta julkaisuasetukset:
   - **Framework preset:** `None`
   - **Build command:** *(jätä tyhjäksi)*
   - **Build output directory:** `website`
4. Tallenna ja julkaise. `_headers` ja `robots.txt` otetaan käyttöön automaattisesti.

### Vaihtoehto B: Cloudflare Workers Static Assets

```bash
cd website
npx wrangler deploy
```

`wrangler.jsonc` ja `.assetsignore` ovat valmiina tätä varten (ja `.assetsignore` jättää `wrangler.jsonc`-, `README.md`- ja `worker.js`-tiedostot pois julkaistusta paketista).

### Osoitteet

Sivuston pääosoite on `https://kirjanpito.work/`. `worker.js` ohjaa vanhan osoitteen `kirja.vinde.fi` ja osoitteen `www.kirjanpito.work` pysyvästi (301) pääosoitteeseen niin, että polku ja kyselymerkkijono säilyvät. Muut osoitteet saavat sivuston sellaisenaan. Ohjaus toimii vain Workers-julkaisussa (vaihtoehto B), ei Pagesissa.

Kaikki kolme osoitetta liitetään Workeriin Cloudflaren hallintapaneelissa: **Workers & Pages** → Worker → **Settings** → **Domains & Routes** → **Add** → **Custom domain**. Jos lisäät uuden vanhan osoitteen, lisää se myös `worker.js`-tiedoston `REDIRECT_HOSTS`-listaan.
