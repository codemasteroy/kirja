// Ohjaa vanhat osoitteet pysyvästi pääosoitteeseen kirjanpito.work.
// Polku ja kyselymerkkijono säilyvät, joten vanhat linkit toimivat.
// Muut osoitteet (pääosoite, workers.dev ja esikatselut) saavat sivuston sellaisenaan.
const CANONICAL_HOST = "kirjanpito.work";
const REDIRECT_HOSTS = new Set(["kirja.vinde.fi", "www.kirjanpito.work"]);

// Työpöytäsovelluksen päivitysilmoitus lukee osoitteesta /version.json uusimman julkaisun
// numeron. Vastaus tehdään GitHubin julkaisuista, joten se muuttuu vasta, kun julkaisu
// ladattavine tiedostoineen on valmis. Sovellukselle palautetaan vain versiot, päivämäärä ja
// tieto tietoturvakorjauksista, ei linkkejä tai muuta tekstiä.
//
// Valmis vastaus pidetään Cloudflaren välimuistissa, joten GitHubin rajapintaa kutsutaan
// enintään kerran 15 minuutissa kussakin konesalissa. Jos ympäristössä on GITHUB_TOKEN
// (pelkkä lukuoikeus julkisiin tietoihin), kutsut tehdään sillä, jolloin jaetun IP-osoitteen
// pyyntörajat eivät haittaa.
const RELEASES_API = "https://api.github.com/repos/codemasteroy/kirja/releases?per_page=30";
const VERSION_CACHE_SECONDS = 900;
const VERSION_CACHE_KEY = `https://${CANONICAL_HOST}/version.json`;
const STABLE_VERSION = /^\d{1,9}\.\d{1,9}\.\d{1,9}$/;
const JSON_HEADERS = {
  "Content-Type": "application/json; charset=utf-8",
  "X-Content-Type-Options": "nosniff",
};

function compareVersions(a, b) {
  const pa = a.split(".").map(Number);
  const pb = b.split(".").map(Number);
  for (let i = 0; i < 3; i++) {
    if (pa[i] !== pb[i]) return pa[i] - pb[i];
  }
  return 0;
}

function hasSecuritySection(release) {
  return /^###\s+Security\b/m.test(String(release.body ?? ""));
}

async function buildVersionResponse(env) {
  const headers = {
    Accept: "application/vnd.github+json",
    "User-Agent": "kirjanpito.work",
  };
  if (env.GITHUB_TOKEN) headers.Authorization = `Bearer ${env.GITHUB_TOKEN}`;
  const res = await fetch(RELEASES_API, { headers });
  if (!res.ok) throw new Error(`GitHub ${res.status}`);
  const list = await res.json();
  if (!Array.isArray(list)) throw new Error("unexpected answer");
  const stable = list
    .filter((r) => r && !r.draft && !r.prerelease)
    .map((r) => ({ release: r, version: String(r.tag_name ?? "").replace(/^v/, "") }))
    .filter((r) => STABLE_VERSION.test(r.version))
    .sort((a, b) => compareVersions(b.version, a.version));
  if (!stable.length) throw new Error("no stable release");

  const latest = stable[0];
  const newestSecurity = stable.find((r) => hasSecuritySection(r.release));
  const published = latest.release.published_at;
  const body = {
    version: latest.version,
    published_at: typeof published === "string" && published.length <= 40 ? published : null,
    security: hasSecuritySection(latest.release),
    latest_security_version: newestSecurity ? newestSecurity.version : null,
  };
  return new Response(JSON.stringify(body), {
    headers: { ...JSON_HEADERS, "Cache-Control": `public, max-age=${VERSION_CACHE_SECONDS}` },
  });
}

async function versionResponse(env, ctx) {
  const cache = typeof caches !== "undefined" ? caches.default : null;
  let response = cache ? await cache.match(VERSION_CACHE_KEY) : undefined;
  if (!response) {
    try {
      response = await buildVersionResponse(env);
    } catch {
      return new Response(JSON.stringify({ error: "unavailable" }), {
        status: 503,
        headers: { ...JSON_HEADERS, "Cache-Control": "no-store" },
      });
    }
    if (cache) ctx.waitUntil(cache.put(VERSION_CACHE_KEY, response.clone()));
  }
  return response;
}

export default {
  async fetch(request, env, ctx) {
    const url = new URL(request.url);
    if (REDIRECT_HOSTS.has(url.hostname)) {
      url.protocol = "https:";
      url.hostname = CANONICAL_HOST;
      url.port = "";
      return Response.redirect(url.toString(), 301);
    }
    if (url.pathname === "/version.json") {
      if (request.method !== "GET" && request.method !== "HEAD") {
        return new Response(null, { status: 405, headers: { Allow: "GET, HEAD" } });
      }
      const response = await versionResponse(env, ctx);
      if (request.method === "HEAD") {
        return new Response(null, { status: response.status, headers: response.headers });
      }
      return response;
    }
    return env.ASSETS.fetch(request);
  },
};
