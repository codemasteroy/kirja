// Ohjaa vanhat osoitteet pysyvästi pääosoitteeseen kirjanpito.work.
// Polku ja kyselymerkkijono säilyvät, joten vanhat linkit toimivat.
// Muut osoitteet (pääosoite, workers.dev ja esikatselut) saavat sivuston sellaisenaan.
const CANONICAL_HOST = "kirjanpito.work";
const REDIRECT_HOSTS = new Set(["kirja.vinde.fi", "www.kirjanpito.work"]);

// Työpöytäsovelluksen päivitysilmoitus lukee osoitteesta /version.json uusimman julkaisun
// numeron. Vastaus tehdään GitHubin uusimmasta julkaisusta, joten se muuttuu vasta, kun
// julkaisu ladattavine tiedostoineen on valmis. Sovellukselle palautetaan vain versio,
// päivämäärä ja tieto tietoturvakorjauksista, ei linkkejä tai muuta tekstiä.
const LATEST_RELEASE_API = "https://api.github.com/repos/codemasteroy/kirja/releases/latest";
const VERSION_CACHE_SECONDS = 900;

async function versionResponse() {
  const headers = {
    "Content-Type": "application/json; charset=utf-8",
    "X-Content-Type-Options": "nosniff",
  };
  try {
    const res = await fetch(LATEST_RELEASE_API, {
      headers: {
        Accept: "application/vnd.github+json",
        "User-Agent": "kirjanpito.work",
      },
      cf: { cacheTtl: VERSION_CACHE_SECONDS, cacheEverything: true },
    });
    if (!res.ok) throw new Error(`GitHub ${res.status}`);
    const release = await res.json();
    const version = String(release.tag_name ?? "").replace(/^v/, "");
    if (release.draft || release.prerelease || !/^\d{1,9}\.\d{1,9}\.\d{1,9}$/.test(version)) {
      throw new Error("no stable release");
    }
    const published = typeof release.published_at === "string" ? release.published_at : null;
    const body = {
      version,
      published_at: published && published.length <= 40 ? published : null,
      security: /^###\s+Security\b/m.test(String(release.body ?? "")),
    };
    return new Response(JSON.stringify(body), {
      headers: { ...headers, "Cache-Control": `public, max-age=${VERSION_CACHE_SECONDS}` },
    });
  } catch {
    return new Response(JSON.stringify({ error: "unavailable" }), {
      status: 503,
      headers: { ...headers, "Cache-Control": "no-store" },
    });
  }
}

export default {
  async fetch(request, env) {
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
      return versionResponse();
    }
    return env.ASSETS.fetch(request);
  },
};
