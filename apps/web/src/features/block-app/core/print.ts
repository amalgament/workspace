/**
 * The document the host prints for an app. The app hands a snapshot (HTML
 * and CSS); the host strips everything that could run, load or leave, and
 * prints it in a frame that runs no script. Images load only from where the
 * app frame's own may: inline, blob, and the declared hosts.
 */
import { imageSources } from './srcdoc';

export type PrintSnapshot = { title: string; html: string; css: string };

/** Elements that run, load, embed or navigate; never printed. */
const DROPPED = [
  'script',
  'iframe',
  'frame',
  'frameset',
  'object',
  'embed',
  'portal',
  'fencedframe',
  'link',
  'meta',
  'base',
  'form',
  'noscript',
  'template',
];

/** Attributes whose value is a URL; kept only for inline images. */
const URL_ATTRIBUTES = [
  'href',
  'src',
  'srcset',
  'action',
  'formaction',
  'xlink:href',
  'poster',
  'background',
  'ping',
];

/**
 * The snapshot's body with nothing that runs or reaches out: no scripts,
 * frames, links, meta or base elements, no event handlers, and no URL
 * attribute except an image's own `src`. Parsed by `DOMParser`, which runs
 * nothing it parses.
 */
export function cleanPrintHtml(html: string): string {
  const parsed = new DOMParser().parseFromString(html, 'text/html');
  for (const element of [...parsed.querySelectorAll(DROPPED.join(','))])
    element.remove();
  for (const element of [...parsed.querySelectorAll('*')]) {
    for (const attribute of [...element.attributes]) {
      const name = attribute.name.toLowerCase();
      const imageSource = element.localName === 'img' && name === 'src';
      if (
        name.startsWith('on') ||
        name === 'srcdoc' ||
        (name === 'style' &&
          /url\s*\(|expression\s*\(/i.test(attribute.value)) ||
        (URL_ATTRIBUTES.includes(name) && !imageSource)
      )
        element.removeAttribute(attribute.name);
    }
  }
  return parsed.body.innerHTML;
}

/** Text safe inside a `<style>` element. */
function inertCss(css: string): string {
  return css.replace(/<\/(style)/gi, '<\\/$1').replace(/@import/gi, '');
}

/** Text safe inside `<title>`. */
function inertTitle(title: string): string {
  return title.replace(/[<&]/g, (character) =>
    character === '<' ? '&lt;' : '&amp;'
  );
}

/** The print document for a snapshot, with its own locked policy. */
export function printDocument(
  snapshot: PrintSnapshot,
  imageHosts: readonly string[]
): string {
  const policy = [
    "default-src 'none'",
    "style-src 'unsafe-inline'",
    imageSources(imageHosts),
    'font-src data:',
    "form-action 'none'",
    "base-uri 'none'",
  ].join('; ');
  return `<!doctype html>
<html>
<head>
<meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="${policy}">
<meta name="referrer" content="no-referrer">
<title>${inertTitle(snapshot.title)}</title>
<style>${inertCss(snapshot.css)}</style>
</head>
<body>
${cleanPrintHtml(snapshot.html)}
</body>
</html>`;
}
