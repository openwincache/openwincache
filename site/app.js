(() => {
  // 1. Light / Dark theme toggle (follows system by default)
  const root = document.documentElement;
  const themeBtn = document.getElementById("theme-toggle");
  const savedTheme = localStorage.getItem("owc-theme");
  if (savedTheme === "light" || savedTheme === "dark") {
    root.setAttribute("data-theme", savedTheme);
  }

  if (themeBtn) {
    themeBtn.addEventListener("click", () => {
      const systemDark = window.matchMedia("(prefers-color-scheme: dark)").matches;
      const current = root.getAttribute("data-theme") || (systemDark ? "dark" : "light");
      const next = current === "dark" ? "light" : "dark";
      root.setAttribute("data-theme", next);
      localStorage.setItem("owc-theme", next);
    });
  }

  // 2. Fetch latest stable GitHub Release for direct installer link & version info
  const RELEASE_API = "https://api.github.com/repos/openwincache/openwincache/releases/latest";
  const downloadLinks = document.querySelectorAll(".js-download-link");
  const metaEl = document.getElementById("release-meta");

  fetch(RELEASE_API, { headers: { Accept: "application/vnd.github+json" } })
    .then((res) => (res.ok ? res.json() : null))
    .then((release) => {
      if (!release || !release.tag_name) return;
      const assets = Array.isArray(release.assets) ? release.assets : [];
      const exe = assets.find((a) => /setup\.exe$/i.test(a.name)) || assets.find((a) => /\.exe$/i.test(a.name));

      if (exe && exe.browser_download_url) {
        downloadLinks.forEach((a) => {
          a.setAttribute("href", exe.browser_download_url);
        });
      }

      if (metaEl) {
        const sizeMb = exe && exe.size ? ` · ${(exe.size / (1024 * 1024)).toFixed(1)} MB` : "";
        metaEl.textContent = `Latest ${release.tag_name}${sizeMb} · Windows 10 & 11 (64-bit) · Free & open source (GPLv3)`;
      }
    })
    .catch(() => {
      // Fall back quietly to the /releases/latest link already in the HTML
    });
})();
