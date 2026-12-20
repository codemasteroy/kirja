// Ohjaa vanhat osoitteet pysyvästi pääosoitteeseen kirjanpito.work.
// Polku ja kyselymerkkijono säilyvät, joten vanhat linkit toimivat.
// Muut osoitteet (pääosoite, workers.dev ja esikatselut) saavat sivuston sellaisenaan.
const CANONICAL_HOST = "kirjanpito.work";
const REDIRECT_HOSTS = new Set(["kirja.vinde.fi", "www.kirjanpito.work"]);

export default {
  async fetch(request, env) {
    const url = new URL(request.url);
    if (REDIRECT_HOSTS.has(url.hostname)) {
      url.protocol = "https:";
      url.hostname = CANONICAL_HOST;
      url.port = "";
      return Response.redirect(url.toString(), 301);
    }
    return env.ASSETS.fetch(request);
  },
};
