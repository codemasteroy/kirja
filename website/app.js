(() => {
  const REPO = "codemasteroy/kirja";
  const RELEASE_API = `https://api.github.com/repos/${REPO}/releases/latest`;

  // 0. Old single-page anchors now live on their own pages
  const MOVED_ANCHORS = { "#lataa": "/lataa", "#ominaisuudet": "/ominaisuudet" };
  if (window.location.pathname === "/" && MOVED_ANCHORS[window.location.hash]) {
    window.location.replace(MOVED_ANCHORS[window.location.hash]);
    return;
  }

  // Swap the sprite symbol shown inside a button, keeping the ?v= cache token
  function setIcon(button, name) {
    const use = button.querySelector("use");
    if (use) use.setAttribute("href", use.getAttribute("href").replace(/#.*$/, `#${name}`));
  }

  // 1. Mobile navigation drawer
  const navToggle = document.getElementById("nav-toggle");
  const navLinks = document.getElementById("paa-navigaatio");
  if (navToggle && navLinks) {
    navToggle.addEventListener("click", () => {
      const open = navLinks.classList.toggle("open");
      navToggle.setAttribute("aria-expanded", String(open));
      setIcon(navToggle, open ? "close" : "menu");
    });
    navLinks.querySelectorAll("a").forEach((link) => {
      link.addEventListener("click", () => {
        navLinks.classList.remove("open");
        navToggle.setAttribute("aria-expanded", "false");
        setIcon(navToggle, "menu");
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
  const copyLabel = document.getElementById("cli-copy-label");

  function setCopyState(label, copied) {
    copyLabel.textContent = label;
    copyBtn.classList.toggle("copied", copied);
    setIcon(copyBtn, copied ? "check" : "copy");
  }

  function activateCli(key) {
    cliTabs.forEach((tab) => {
      tab.setAttribute("aria-selected", String(tab.dataset.cli === key));
    });
    cliPanels.forEach((panel) => {
      panel.hidden = panel.id !== `cli-panel-${key}`;
    });
    if (copyBtn) {
      setCopyState("Kopioi", false);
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
        setCopyState("Kopioitu!", true);
        setTimeout(() => setCopyState("Kopioi", false), 2000);
      } catch {
        setCopyState("Valitse ja kopioi", false);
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
    const heroLabel = document.getElementById("hero-download-label");
    const labels = {
      macos: "Lataa kirja macOS:lle",
      windows: "Lataa kirja Windowsille",
      linux: "Lataa kirja Linuxille",
    };
    if (heroLabel && labels[detectedOS]) {
      heroLabel.textContent = labels[detectedOS];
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

      const notesSummary = document.getElementById("release-notes-summary");
      const notesBody = document.getElementById("release-notes-body");
      if (notesSummary) {
        notesSummary.textContent = `Julkaisutiedot — ${release.tag_name}`;
      }
      if (notesBody && typeof release.body === "string" && release.body.trim()) {
        const frag = document.createDocumentFragment();
        let activeList = null;

        const flushList = () => {
          if (activeList) {
            frag.appendChild(activeList);
            activeList = null;
          }
        };

        for (const rawLine of release.body.split(/\r?\n/)) {
          const line = rawLine.trim();
          if (!line) continue;
          const headingMatch = /^#{2,4}\s+(.+)$/.exec(line);
          if (headingMatch) {
            flushList();
            const h = document.createElement("h3");
            h.textContent = headingMatch[1].trim();
            frag.appendChild(h);
            continue;
          }
          const bulletMatch = /^[-*]\s+(.+)$/.exec(line);
          if (bulletMatch) {
            if (!activeList) activeList = document.createElement("ul");
            const li = document.createElement("li");
            li.textContent = bulletMatch[1].replace(/\*\*([^*]+)\*\*/g, "$1").replace(/`([^`]+)`/g, "$1");
            activeList.appendChild(li);
            continue;
          }
          flushList();
          const p = document.createElement("p");
          p.textContent = line;
          frag.appendChild(p);
        }
        flushList();

        const footer = document.createElement("p");
        footer.className = "release-notes-footer";
        const clLink = document.createElement("a");
        clLink.href = `https://github.com/${REPO}/blob/main/CHANGELOG.md`;
        clLink.target = "_blank";
        clLink.rel = "noopener";
        clLink.textContent = "Koko muutoshistoria (CHANGELOG.md)";
        footer.appendChild(clLink);
        if (releaseHtmlUrl) {
          footer.appendChild(document.createTextNode(" · "));
          const relLink = document.createElement("a");
          relLink.href = releaseHtmlUrl;
          relLink.target = "_blank";
          relLink.rel = "noopener";
          relLink.textContent = `GitHub Release ${release.tag_name}`;
          footer.appendChild(relLink);
        }
        frag.appendChild(footer);

        notesBody.replaceChildren(frag);
      }
    } catch {
      // Static fallback links to /releases/latest remain active.
    }
  }

  if (document.getElementById("release-tag")) {
    loadLatestRelease();
  }
})();
