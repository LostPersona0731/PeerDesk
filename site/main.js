// PeerDesk site: small enhancements; the page works without them.
(() => {
  const RELEASES = "shadow-lo/PeerDesk-releases";
  const reduce = matchMedia("(prefers-reduced-motion: reduce)").matches;

  // Sticky nav border once scrolled.
  const nav = document.getElementById("nav");
  const onScroll = () => nav.classList.toggle("scrolled", scrollY > 8);
  addEventListener("scroll", onScroll, { passive: true });
  onScroll();

  // Reveal on scroll.
  const items = document.querySelectorAll(".rv");
  if ("IntersectionObserver" in window && !reduce) {
    const io = new IntersectionObserver((entries) => {
      for (const e of entries) if (e.isIntersecting) { e.target.classList.add("in"); io.unobserve(e.target); }
    }, { rootMargin: "0px 0px -8% 0px" });
    items.forEach((el) => io.observe(el));
  } else {
    items.forEach((el) => el.classList.add("in"));
  }

  // Cursor glow on feature cards.
  document.querySelectorAll(".card").forEach((c) => {
    c.addEventListener("pointermove", (e) => {
      const r = c.getBoundingClientRect();
      c.style.setProperty("--mx", `${e.clientX - r.left}px`);
      c.style.setProperty("--my", `${e.clientY - r.top}px`);
    });
  });

  // Typing IDs in the step demo and the app mock.
  const ids = ["8839d65e990524f3e5eb", "df3123a7c09e41fedb20", "a32afd51be2c7aaf36b1"];
  const step = document.getElementById("typed");
  const mock = document.getElementById("mockid");
  const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
  async function type(el, text, { placeholder, speed = 70 } = {}) {
    for (let i = 1; i <= text.length; i++) {
      el.textContent = text.slice(0, i);
      el.classList.add("typed");
      await sleep(speed);
    }
    await sleep(1600);
    if (placeholder) { el.textContent = placeholder; el.classList.remove("typed"); }
    else el.textContent = "";
    await sleep(700);
  }
  async function loop(el, opts) {
    if (!el) return;
    if (reduce) { el.textContent = ids[0]; el.classList.add("typed"); return; }
    for (let i = 0; ; i = (i + 1) % ids.length) await type(el, ids[i], opts);
  }
  loop(step);
  setTimeout(() => loop(mock, { placeholder: "Remote device ID", speed: 55 }), 1200);

  // Latest version, date and size from the releases repository.
  const ver = document.getElementById("ver");
  fetch(`https://api.github.com/repos/${RELEASES}/releases/latest`, { headers: { Accept: "application/vnd.github+json" } })
    .then((r) => (r.ok ? r.json() : Promise.reject(r.status)))
    .then((rel) => {
      const asset = (rel.assets || []).find((a) => a.name === "PeerDesk-setup.exe");
      const date = new Date(rel.published_at).toLocaleDateString("en-US", { month: "short", day: "numeric", year: "numeric" });
      const parts = [`Version ${String(rel.tag_name).replace(/^v/, "")}`, date];
      if (asset) parts.push(`${(asset.size / 1048576).toFixed(1)} MB`);
      parts.push("Windows 10 / 11");
      ver.textContent = parts.join(" · ");

      // Headline of the latest release: the first note, up to its first colon or full stop.
      const first = String(rel.body || "").split("\n").map((l) => l.replace(/^\s*[-*]\s*/, "").trim()).find(Boolean);
      if (first) {
        let line = first.replace(/[*_`]/g, "").split(/[:.](?:\s|$)/)[0].trim();
        if (line.length > 80) line = line.slice(0, 77).replace(/\s+\S*$/, "") + "…";
        document.getElementById("news-tag").textContent = `New in ${String(rel.tag_name).replace(/^v/, "")}`;
        document.getElementById("news-text").textContent = line;
        document.getElementById("news").title = first;
      }
      if (rel.html_url) document.getElementById("news").href = rel.html_url;
    })
    .catch(() => {});
})();
