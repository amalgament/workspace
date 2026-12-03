// Runs inside the captured page after it loads. It walks down the page so
// lazy images and reveal-on-scroll sections load, returns to the top, then
// reads the page's bands (header, hero, sections, footer) with their boxes and
// computed styles, its links, text and every asset it loads, and leaves them
// as JSON in a <script type="application/json"> element whose id is a fresh
// random name per render (__AMG_MARK__ is replaced before it is sent). The
// browser waits for that element before the screenshot, so the screenshot is
// of the page as read. The script first empties and removes its own element,
// so the page's code cannot read the name and plant an element of its own.
(async () => {
  const MARK = "__AMG_MARK__";
  const me = document.currentScript;
  if (me) {
    me.textContent = "";
    me.remove();
  }
  const out = { sections: [], links: [], assets: [], inlineSvgs: 0 };
  const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  try {
    const root = document.scrollingElement || document.documentElement;
    const step = Math.max(300, Math.floor(innerHeight * 0.8));
    for (let y = 0, i = 0; y < root.scrollHeight && i < 60; y += step, i += 1) {
      scrollTo(0, y);
      await wait(120);
    }
    scrollTo(0, 0);
    await wait(400);
    try {
      await document.fonts.ready;
    } catch (_) {}

    const px = (value) => Math.round(parseFloat(value) || 0);
    const clip = (text, n) => (text || "").replace(/\s+/g, " ").trim().slice(0, n);
    const rect = (el) => {
      const r = el.getBoundingClientRect();
      return { x: Math.round(r.left + scrollX), y: Math.round(r.top + scrollY), w: Math.round(r.width), h: Math.round(r.height) };
    };
    const visible = (el) => {
      const s = getComputedStyle(el);
      if (s.display === "none" || s.visibility === "hidden") return false;
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0;
    };
    const font = (s) => ({
      family: clip(s.fontFamily, 120),
      size: px(s.fontSize),
      weight: px(s.fontWeight) || 400,
      lineHeight: s.lineHeight === "normal" ? 0 : px(s.lineHeight),
    });
    const box4 = (s, side) => [px(s[side + "Top"]), px(s[side + "Right"]), px(s[side + "Bottom"]), px(s[side + "Left"])];
    const clear = (color) => !color || color === "transparent" || /rgba\([^)]*,\s*0\)$/.test(color);
    const paintedBackground = (el) => {
      for (let node = el; node; node = node.parentElement) {
        const color = getComputedStyle(node).backgroundColor;
        if (!clear(color)) return color;
      }
      return "rgb(255, 255, 255)";
    };
    const pageWidth = root.clientWidth || innerWidth;
    const SKIP = /^(SCRIPT|STYLE|LINK|META|NOSCRIPT|TEMPLATE|IFRAME)$/;
    const SEMANTIC = /^(HEADER|NAV|SECTION|FOOTER|ARTICLE|ASIDE|FORM)$/;
    const kids = (el) => Array.from(el.children).filter((c) => !SKIP.test(c.tagName) && visible(c));
    const band = (el) => {
      const r = el.getBoundingClientRect();
      return r.width >= pageWidth * 0.6 && r.height >= 24;
    };

    // A band is a slice of the page as wide as most of it. Wrappers that hold
    // one band, or several bands in a tall plain container, are opened up;
    // semantic elements and leaves are kept as they are.
    const bands = [];
    const collect = (el, depth) => {
      const inner = kids(el).filter(band);
      if (inner.length === 0) {
        if (el !== document.body) bands.push(el);
        return;
      }
      if (depth >= 8) {
        bands.push(...inner);
        return;
      }
      if (inner.length === 1 && !SEMANTIC.test(inner[0].tagName)) {
        collect(inner[0], depth + 1);
        return;
      }
      for (const kid of inner) {
        const grandkids = kids(kid).filter(band);
        const opens = kid.tagName === "MAIN" || (!SEMANTIC.test(kid.tagName) && grandkids.length > 1 && kid.getBoundingClientRect().height > innerHeight * 1.5);
        if (opens) collect(kid, depth + 1);
        else bands.push(kid);
      }
    };
    collect(document.body, 0);
    bands.sort((a, b) => a.getBoundingClientRect().top - b.getBoundingClientRect().top);

    let sawHero = false;
    const roleOf = (el, index, count) => {
      const tag = el.tagName;
      const aria = el.getAttribute("role");
      if (tag === "HEADER" || aria === "banner") return "header";
      if (tag === "FOOTER" || aria === "contentinfo") return "footer";
      if (tag === "NAV" || aria === "navigation") return "nav";
      if (index === 0 && el.querySelector("nav, a") && el.getBoundingClientRect().height < 240) return "header";
      if (index === count - 1 && el.querySelectorAll("a").length >= 3) return "footer";
      if (!sawHero && el.querySelector("h1")) {
        sawHero = true;
        return "hero";
      }
      if (el.querySelector("form")) return "form";
      return "section";
    };
    const layoutOf = (s) => {
      if (s.display.includes("grid")) {
        const columns = s.gridTemplateColumns.split(" ").filter(Boolean).length;
        return "grid " + columns + " columns";
      }
      if (s.display.includes("flex")) return "flex " + (s.flexDirection.startsWith("column") ? "column" : "row");
      return "block";
    };
    const buttonsOf = (el) =>
      Array.from(el.querySelectorAll("a, button, input[type=submit]"))
        .filter((b) => {
          if (!visible(b)) return false;
          const s = getComputedStyle(b);
          return (!clear(s.backgroundColor) || px(s.borderTopWidth) > 0) && clip(b.textContent || b.value, 60);
        })
        .slice(0, 3)
        .map((b) => {
          const s = getComputedStyle(b);
          return {
            text: clip(b.textContent || b.value, 60),
            background: s.backgroundColor,
            color: s.color,
            border: px(s.borderTopWidth) > 0 ? s.borderTopWidth + " " + s.borderTopStyle + " " + s.borderTopColor : null,
            radius: s.borderRadius,
            padding: box4(s, "padding"),
            font: font(s),
            rect: rect(b),
          };
        });

    const kept = bands.filter((el) => el.getBoundingClientRect().height >= 24).slice(0, 40);
    out.sections = kept.map((el, index) => {
      const s = getComputedStyle(el);
      // The element that lays out the content: the band, or the first
      // container inside it that holds more than one child.
      let layout = el;
      for (let k = 0; k < 4; k += 1) {
        const inner = kids(layout);
        if (inner.length === 1) layout = inner[0];
        else break;
      }
      const ls = getComputedStyle(layout);
      const items = kids(layout);
      const firstTop = items.length ? Math.round(items[0].getBoundingClientRect().top) : 0;
      const columns = items.filter((item) => Math.abs(Math.round(item.getBoundingClientRect().top) - firstTop) < 4).length;
      const heading = el.querySelector("h1, h2, h3");
      const hs = heading ? getComputedStyle(heading) : null;
      const backgroundImages = Array.from(el.querySelectorAll("*")).slice(0, 400).filter((node) => getComputedStyle(node).backgroundImage.includes("url(")).length;
      const name = el.id || (typeof el.className === "string" ? el.className.split(" ")[0] : "");
      return {
        role: roleOf(el, index, kept.length),
        tag: el.tagName.toLowerCase(),
        name: name ? name.slice(0, 40) : null,
        rect: rect(el),
        content: rect(layout),
        background: paintedBackground(el),
        backgroundImage: s.backgroundImage !== "none" ? s.backgroundImage.slice(0, 300) : null,
        color: s.color,
        padding: box4(s, "padding"),
        gap: px(ls.rowGap) || px(ls.columnGap),
        layout: layoutOf(ls),
        columns,
        align: [ls.alignItems, ls.justifyContent, s.textAlign].join(" "),
        font: font(s),
        heading: heading
          ? {
              tag: heading.tagName.toLowerCase(),
              text: clip(heading.textContent, 120),
              font: font(hs),
              color: hs.color,
              transform: hs.textTransform !== "none" ? hs.textTransform : null,
              letterSpacing: hs.letterSpacing !== "normal" ? hs.letterSpacing : null,
            }
          : null,
        buttons: buttonsOf(el),
        images: el.querySelectorAll("img, picture, video, svg").length + backgroundImages,
        text: clip(el.innerText, 200),
      };
    });

    out.links = Array.from(document.querySelectorAll("a[href]"))
      .map((a) => ({ href: a.href, text: clip(a.textContent, 60), nav: !!a.closest("header, nav, [role=navigation]") }))
      .filter((link) => /^https?:/.test(link.href))
      .slice(0, 400);

    const assets = new Map();
    const add = (url, kind) => {
      try {
        const u = new URL(url, document.baseURI);
        if (/^https?:$/.test(u.protocol) && !assets.has(u.href)) assets.set(u.href, kind);
      } catch (_) {}
    };
    const picture = (url) => (/\.svg(\?|#|$)/i.test(url) ? "svg" : "image");
    document.querySelectorAll("img").forEach((img) => {
      const src = img.currentSrc || img.src;
      if (src) add(src, picture(src));
    });
    document.querySelectorAll("video").forEach((video) => {
      if (video.currentSrc || video.src) add(video.currentSrc || video.src, "video");
      if (video.poster) add(video.poster, "image");
      video.querySelectorAll("source").forEach((source) => source.src && add(source.src, "video"));
    });
    document.querySelectorAll("link[rel~='icon'], link[rel='apple-touch-icon']").forEach((link) => add(link.href, "icon"));
    document.querySelectorAll("link[rel~='stylesheet']").forEach((link) => add(link.href, "stylesheet"));
    Array.from(document.querySelectorAll("body *"))
      .slice(0, 3000)
      .forEach((node) => {
        const value = getComputedStyle(node).backgroundImage;
        if (!value || value === "none") return;
        for (const match of value.matchAll(/url\(["']?([^"')]+)["']?\)/g)) add(match[1], picture(match[1]));
      });
    performance.getEntriesByType("resource").forEach((entry) => {
      if (/\.(woff2?|ttf|otf|eot)(\?|#|$)/i.test(entry.name)) add(entry.name, "font");
      else if (entry.initiatorType === "img" || /\.(png|jpe?g|gif|webp|avif|svg)(\?|#|$)/i.test(entry.name)) add(entry.name, picture(entry.name));
    });
    out.assets = Array.from(assets, ([url, kind]) => ({ url, kind })).slice(0, 600);
    out.inlineSvgs = document.querySelectorAll("svg:not(img svg)").length;

    const description = document.querySelector("meta[name='description']");
    out.url = location.href;
    out.title = clip(document.title, 200);
    out.description = description ? clip(description.content, 400) : null;
    out.height = Math.max(root.scrollHeight, document.body ? document.body.scrollHeight : 0);
    out.width = pageWidth;
    out.text = (document.body ? document.body.innerText : "").slice(0, 20000);
  } catch (error) {
    out.error = String(error).slice(0, 300);
  } finally {
    const tag = document.createElement("script");
    tag.type = "application/json";
    tag.id = MARK;
    tag.textContent = JSON.stringify(out).replace(/</g, "\\u003c");
    (document.body || document.documentElement).appendChild(tag);
  }
})();
