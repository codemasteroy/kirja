# kirja — Verkkosivusto

Staattinen, nollakäännöksen (zero-build) verkkosivusto `kirja`-projektille. Ei Node-riippuvuuksia, ei ulkoisia fontteja, ei seurantaskriptejä.

## Paikallinen esikatselu

```bash
python3 -m http.server 8080 --directory website
```

Avaa selaimessa `http://localhost:8080`.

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

`wrangler.jsonc` ja `.assetsignore` ovat valmiina tätä varten (ja `.assetsignore` jättää `wrangler.jsonc`- ja `README.md`-tiedostot pois julkaistusta paketista).
