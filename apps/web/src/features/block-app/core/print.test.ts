import { describe, expect, it } from 'vitest';
import { cleanPrintHtml, printDocument } from './print';

describe('the print document', () => {
  it('keeps content and drops everything that runs, loads or leaves', () => {
    const cleaned = cleanPrintHtml(
      [
        '<h1 onclick="x()">Report</h1>',
        '<script>steal()</script>',
        '<iframe src="https://evil.example"></iframe>',
        '<meta http-equiv="refresh" content="0;url=https://evil.example">',
        '<base href="https://evil.example/">',
        '<a href="https://evil.example">link</a>',
        '<img src="https://images.example.com/a.png" onerror="x()" srcset="https://evil.example/b.png 2x">',
        '<div style="background:url(https://evil.example/t.png)">styled</div>',
        '<form action="https://evil.example"><input></form>',
      ].join('')
    );
    expect(cleaned).toContain('<h1>Report</h1>');
    expect(cleaned).toContain('link');
    expect(cleaned).toContain('<img src="https://images.example.com/a.png">');
    expect(cleaned).toContain('styled');
    for (const gone of [
      'onclick',
      'onerror',
      '<script',
      '<iframe',
      '<meta',
      '<base',
      '<form',
      'href=',
      'srcset',
      'url(',
      'evil.example',
    ])
      expect(cleaned).not.toContain(gone);
  });

  it('allows images only from inline, blob and the declared hosts', () => {
    const html = printDocument(
      { title: 'Q3 <report>', html: '<p>x</p>', css: 'p{color:red}</style><script>x()</script>' },
      ['images.example.com', 'bad host;script-src *']
    );
    const policy = /content="(default-src[^"]*)"/.exec(html)?.[1] ?? '';
    expect(policy).toContain("default-src 'none'");
    expect(policy).toContain('img-src data: blob: https://images.example.com');
    expect(policy).not.toContain('script-src');
    expect(policy).not.toContain('bad host');
    expect(html).toContain('<title>Q3 &lt;report></title>');
    expect(html).not.toContain('</style><script>');
  });
});
