import type { ReactNode } from 'react';
import { Button } from '@/components/ui/button';

const JSON_TOKEN_RE =
  /("(?:\\u[a-fA-F0-9]{4}|\\[^u]|[^\\"])*"(?:\s*:)?|\b(?:true|false|null)\b|-?\d+(?:\.\d*)?(?:[eE][+-]?\d+)?|[{}\[\],:])/g;

function highlightJsonLine(line: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  let lastIndex = 0;
  let key = 0;

  for (const match of line.matchAll(JSON_TOKEN_RE)) {
    const token = match[0];
    const index = match.index ?? 0;

    if (index > lastIndex) {
      nodes.push(line.slice(lastIndex, index));
    }

    if (token.startsWith('"') && token.endsWith(':')) {
      const colonIdx = token.lastIndexOf(':');
      const prop = token.slice(0, colonIdx);
      const rest = token.slice(colonIdx);
      nodes.push(
        <span key={key++} className="text-sky-300">
          {prop}
        </span>,
        <span key={key++} className="text-slate-400">
          {rest}
        </span>,
      );
    } else if (token.startsWith('"')) {
      nodes.push(
        <span key={key++} className="text-emerald-300">
          {token}
        </span>,
      );
    } else if (token === 'true' || token === 'false' || token === 'null') {
      nodes.push(
        <span key={key++} className="text-violet-300">
          {token}
        </span>,
      );
    } else if (/^-?\d/.test(token)) {
      nodes.push(
        <span key={key++} className="text-amber-300">
          {token}
        </span>,
      );
    } else {
      nodes.push(
        <span key={key++} className="text-slate-400">
          {token}
        </span>,
      );
    }

    lastIndex = index + token.length;
  }

  if (lastIndex < line.length) {
    nodes.push(line.slice(lastIndex));
  }

  return nodes;
}

export interface JsonCodeBlockProps {
  code: string;
  filename?: string;
  onCopy?: () => void;
  copyLabel?: string;
}

export function JsonCodeBlock({
  code,
  filename,
  onCopy,
  copyLabel = 'Copy JSON',
}: JsonCodeBlockProps) {
  const lines = code.split('\n');

  return (
    <div className="overflow-hidden rounded-card border border-slate-800 bg-[#0d1117] text-slate-100 shadow-card">
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-slate-800 bg-[#161b22] px-4 py-2.5">
        <div className="flex items-center gap-2.5">
          <div className="flex items-center gap-1.5" aria-hidden="true">
            <span className="h-2.5 w-2.5 rounded-full bg-slate-600" />
            <span className="h-2.5 w-2.5 rounded-full bg-slate-600" />
            <span className="h-2.5 w-2.5 rounded-full bg-slate-600" />
          </div>
          {filename && (
            <span className="font-mono text-xs font-medium text-slate-200">{filename}</span>
          )}
          <span className="rounded bg-slate-800 px-1.5 py-0.5 font-mono text-[10px] uppercase tracking-wider text-slate-400">
            JSON
          </span>
        </div>
        {onCopy && (
          <Button
            type="button"
            variant="secondary"
            size="sm"
            onClick={onCopy}
            className="border-slate-700 bg-slate-800 text-slate-100 hover:bg-slate-700 hover:text-white"
          >
            {copyLabel}
          </Button>
        )}
      </div>
      <pre className="overflow-x-auto p-4 font-mono text-xs leading-6">
        <code>
          {lines.map((line, idx) => (
            <div key={idx} className="table-row">
              <span
                aria-hidden="true"
                className="table-cell select-none pr-4 text-right text-slate-600"
              >
                {idx + 1}
              </span>
              <span className="table-cell whitespace-pre">{highlightJsonLine(line)}</span>
            </div>
          ))}
        </code>
      </pre>
    </div>
  );
}
