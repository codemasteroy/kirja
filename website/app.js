(() => {
  const REPO = "codemasteroy/kirja";
  const RELEASE_API = `https://api.github.com/repos/${REPO}/releases/latest`;

  // 1. Mobile navigation drawer
  const navToggle = document.getElementById("nav-toggle");
  const navLinks = document.getElementById("paa-navigaatio");
  if (navToggle && navLinks) {
    navToggle.addEventListener("click", () => {
      const open = navLinks.classList.toggle("open");
      navToggle.setAttribute("aria-expanded", String(open));
    });
    navLinks.querySelectorAll("a").forEach((link) => {
      link.addEventListener("click", () => {
        navLinks.classList.remove("open");
        navToggle.setAttribute("aria-expanded", "false");
      });
    });
  }

  // 2. Screenshot showcase tabs
  const showcaseTabs = Array.from(document.querySelectorAll(".showcase-tab"));
  const showcasePanels = Array.from(document.querySelectorAll(".showcase-panel"));

  function activateShowcase(panelKey) {
    showcaseTabs.forEach((tab) => {
      const active = tab.dataset.panel === panelKey;
      tab.setAttribute("aria-selected", String(active));
    });
    showcasePanels.forEach((panel) => {
      panel.hidden = panel.id !== `panel-${panelKey}`;
    });
  }

  showcaseTabs.forEach((tab) => {
    tab.addEventListener("click", () => activateShowcase(tab.dataset.panel));
  });

  // 3. Screenshot lightbox
  const lightbox = document.getElementById("lightbox");
  const lightboxImg = document.getElementById("lightbox-img");
  const lightboxTitle = document.getElementById("lightbox-title");
  const lightboxClose = document.getElementById("lightbox-close");

  if (lightbox && lightboxImg && lightboxTitle && lightboxClose) {
    document.querySelectorAll("[data-zoom-src]").forEach((trigger) => {
      trigger.addEventListener("click", () => {
        lightboxImg.src = trigger.dataset.zoomSrc;
        lightboxImg.alt = trigger.dataset.zoomTitle || "Kuvakaappaus";
        lightboxTitle.textContent = trigger.dataset.zoomTitle || "Kuvakaappaus";
        if (typeof lightbox.showModal === "function") {
          lightbox.showModal();
        }
      });
    });

    lightboxClose.addEventListener("click", () => lightbox.close());
    lightbox.addEventListener("click", (event) => {
      if (event.target === lightbox) {
        lightbox.close();
      }
    });
  }

  // 4. CLI quickstart tabs & clipboard copy
  const cliTabs = Array.from(document.querySelectorAll(".cli-tab"));
  const cliPanels = Array.from(document.querySelectorAll(".cli-panel"));
  const copyBtn = document.getElementById("cli-copy-btn");

  function activateCli(key) {
    cliTabs.forEach((tab) => {
      tab.setAttribute("aria-selected", String(tab.dataset.cli === key));
    });
    cliPanels.forEach((panel) => {
      panel.hidden = panel.id !== `cli-panel-${key}`;
    });
    if (copyBtn) {
      copyBtn.textContent = "Kopioi";
      copyBtn.classList.remove("copied");
    }
  }

  cliTabs.forEach((tab) => {
    tab.addEventListener("click", () => activateCli(tab.dataset.cli));
  });

  if (copyBtn) {
    copyBtn.addEventListener("click", async () => {
      const activePanel = cliPanels.find((panel) => !panel.hidden);
      if (!activePanel) return;
      const text = activePanel.innerText.trim();
      try {
        await navigator.clipboard.writeText(text);
        copyBtn.textContent = "Kopioitu!";
        copyBtn.classList.add("copied");
        setTimeout(() => {
          copyBtn.textContent = "Kopioi";
          copyBtn.classList.remove("copied");
        }, 2000);
      } catch {
        copyBtn.textContent = "Valitse ja kopioi";
      }
    });
  }

  // 5. Client-side OS detection (highlights recommended download card)
  function detectOS() {
    const ua = (navigator.userAgentData?.platform || navigator.platform || navigator.userAgent || "").toLowerCase();
    if (ua.includes("mac")) return "macos";
    if (ua.includes("win")) return "windows";
    if (ua.includes("linux") || ua.includes("x11")) return "linux";
    return null;
  }

  const detectedOS = detectOS();
  if (detectedOS) {
    const card = document.querySelector(`.download-card[data-os="${detectedOS}"]`);
    if (card) {
      card.classList.add("recommended");
    }
    const heroBtn = document.getElementById("hero-download-btn");
    const labels = {
      macos: "Lataa kirja macOS:lle",
      windows: "Lataa kirja Windowsille",
      linux: "Lataa kirja Linuxille",
    };
    if (heroBtn && labels[detectedOS]) {
      heroBtn.textContent = labels[detectedOS];
    }
  }

  // 6. Progressive enhancement: fetch latest GitHub Release assets
  async function loadLatestRelease() {
    try {
      const res = await fetch(RELEASE_API, {
        headers: { Accept: "application/vnd.github+json" },
      });
      if (!res.ok) return;
      const release = await res.json();
      if (!release || !release.tag_name) return;

      const tagEl = document.getElementById("release-tag");
      const summaryEl = document.getElementById("release-summary");
      const checksumsLink = document.getElementById("checksums-link");

      if (tagEl) {
        tagEl.textContent = `Uusin versio ${release.tag_name}`;
      }
      if (summaryEl && release.published_at) {
        const date = new Date(release.published_at).toLocaleDateString("fi-FI", {
          year: "numeric",
          month: "long",
          day: "numeric",
        });
        summaryEl.textContent = `Julkaistu ${date}. Sisältää valmiit binäärit sekä SHA-256-tarkistussummat.`;
      }

      const ALLOWED_REPO_PREFIX = `https://github.com/${REPO}/`;
      const safeRepoUrl = (url) =>
        typeof url === "string" && url.startsWith(ALLOWED_REPO_PREFIX) ? url : null;

      const assetsByName = new Map(
        (release.assets || [])
          .filter((asset) => safeRepoUrl(asset.browser_download_url))
          .map((asset) => [asset.name, asset.browser_download_url])
      );
      const releaseHtmlUrl = safeRepoUrl(release.html_url);

      document.querySelectorAll("[data-asset]").forEach((anchor) => {
        const directUrl =
          assetsByName.get(anchor.dataset.asset) ||
          (anchor.dataset.fallbackAsset && assetsByName.get(anchor.dataset.fallbackAsset));
        if (directUrl) {
          anchor.href = directUrl;
        } else if (releaseHtmlUrl) {
          anchor.href = releaseHtmlUrl;
        }
      });

      if (checksumsLink) {
        checksumsLink.href = assetsByName.get("SHA256SUMS.txt") || releaseHtmlUrl || checksumsLink.href;
      }
    } catch {
      // Static fallback links to /releases/latest remain active.
    }
  }

  loadLatestRelease();
})();
