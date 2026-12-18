export const POSIX_ENV_KEY_RE = /^[A-Za-z_][A-Za-z0-9_]*$/;

export interface ParsedEnvEntry {
  key: string;
  value: string;
}

export interface ParseDotEnvResult {
  entries: ParsedEnvEntry[];
  skipped: number;
}

function unescapeDoubleQuoted(raw: string): string {
  return raw.replace(/\\([nrt"\\])/g, (_match, ch: string) => {
    switch (ch) {
      case 'n':
        return '\n';
      case 'r':
        return '\r';
      case 't':
        return '\t';
      case '"':
        return '"';
      case '\\':
        return '\\';
      default:
        return ch;
    }
  });
}

function stripInlineComment(raw: string): string {
  // Only treat `#` as a comment when preceded by whitespace so values like `abc#123` stay intact.
  const match = raw.match(/\s+#/);
  return (match && match.index !== undefined ? raw.slice(0, match.index) : raw).trim();
}

export function parseDotEnv(input: string): ParseDotEnvResult {
  const text = input.replace(/^\uFEFF/, '');
  const map = new Map<string, string>();
  let skipped = 0;
  let i = 0;
  const len = text.length;

  while (i < len) {
    // Skip leading blank lines and whitespace on the current line.
    while (i < len && (text[i] === ' ' || text[i] === '\t' || text[i] === '\r' || text[i] === '\n')) {
      i++;
    }
    if (i >= len) break;

    const lineStart = i;
    let lineEnd = i;
    while (lineEnd < len && text[lineEnd] !== '\r' && text[lineEnd] !== '\n') {
      lineEnd++;
    }

    const line = text.slice(lineStart, lineEnd);
    if (line.startsWith('#')) {
      i = lineEnd + 1;
      continue;
    }

    const eqIdx = line.indexOf('=');
    if (eqIdx === -1) {
      skipped++;
      i = lineEnd + 1;
      continue;
    }

    const rawKey = line.slice(0, eqIdx).trim().replace(/^export\s+/, '');
    if (!POSIX_ENV_KEY_RE.test(rawKey)) {
      skipped++;
      i = lineEnd + 1;
      continue;
    }

    let valStart = lineStart + eqIdx + 1;
    while (valStart < lineEnd && (text[valStart] === ' ' || text[valStart] === '\t')) {
      valStart++;
    }

    const quote = valStart < lineEnd ? text[valStart] : '';
    let value: string;

    if (quote === '"' || quote === "'" || quote === '`') {
      let cursor = valStart + 1;
      let closed = false;
      while (cursor < len) {
        if (quote === '"' && text[cursor] === '\\' && cursor + 1 < len) {
          cursor += 2;
          continue;
        }
        if (text[cursor] === quote) {
          closed = true;
          break;
        }
        cursor++;
      }

      if (closed) {
        const inner = text.slice(valStart + 1, cursor).replace(/\r\n/g, '\n');
        value = quote === '"' ? unescapeDoubleQuoted(inner) : inner;
        i = cursor + 1;
        // Advance past any trailing whitespace/comment to the end of the closing line.
        while (i < len && text[i] !== '\r' && text[i] !== '\n') {
          i++;
        }
      } else {
        // Unclosed quote: treat the remainder of this line as a plain value.
        value = stripInlineComment(text.slice(valStart, lineEnd));
        i = lineEnd;
      }
    } else {
      value = stripInlineComment(text.slice(valStart, lineEnd));
      i = lineEnd;
    }

    // Re-insert so duplicate keys preserve last-write order cleanly.
    if (map.has(rawKey)) map.delete(rawKey);
    map.set(rawKey, value);
  }

  return {
    entries: Array.from(map, ([key, value]) => ({ key, value })),
    skipped,
  };
}
