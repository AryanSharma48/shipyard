import { useDeferredValue, useMemo, useRef, useState } from 'react';
import {
  AlertTriangle,
  ArrowDownToLine,
  Check,
  Copy,
  Download,
  Search,
  X,
} from 'lucide-react';
import { toast } from 'sonner';
import { cn } from '@/lib/utils';

export interface LogLineItem {
  id: string;
  timestamp?: string;
  text: string;
}

interface LogViewerProps {
  title?: string;
  subtitle?: string;
  lines: LogLineItem[];
  truncated?: boolean;
  isLoading?: boolean;
  emptyMessage?: string;
  downloadFilename?: string;
  maxHeightClass?: string;
  headerActions?: React.ReactNode;
}

const ERROR_LINE_RE = /\b(error|err|fatal|panic|exception|failed|503|500|traceback)\b/i;
const WARN_LINE_RE = /\b(warn|warning|timeout|retrying|rollback)\b/i;

export function rawContentToLogLines(content: string): LogLineItem[] {
  if (!content) return [];
  return content.split(/\r?\n/).map((text, index) => ({
    id: `line-${index + 1}`,
    text,
  }));
}

export function LogViewer({
  title = 'Logs',
  subtitle,
  lines,
  truncated = false,
  isLoading = false,
  emptyMessage = 'No log output yet.',
  downloadFilename = 'shipyard.log',
  maxHeightClass = 'max-h-[540px]',
  headerActions,
}: LogViewerProps) {
  const [search, setSearch] = useState('');
  const deferredSearch = useDeferredValue(search);
  const [copied, setCopied] = useState(false);
  const scrollRef = useRef<HTMLDivElement | null>(null);

  const filtered = useMemo(() => {
    const q = deferredSearch.trim().toLowerCase();
    if (!q) return lines;
    return lines.filter(
      (line) =>
        line.text.toLowerCase().includes(q) ||
        (line.timestamp && line.timestamp.toLowerCase().includes(q)),
    );
  }, [lines, deferredSearch]);

  const handleCopy = () => {
    const raw = filtered
      .map((l) => (l.timestamp ? `${l.timestamp} ${l.text}` : l.text))
      .join('\n');
    navigator.clipboard.writeText(raw);
    setCopied(true);
    toast.success('Logs copied to clipboard.');
    window.setTimeout(() => setCopied(false), 1500);
  };

  const handleDownload = () => {
    const raw = filtered
      .map((l) => (l.timestamp ? `${l.timestamp} ${l.text}` : l.text))
      .join('\n');
    const blob = new Blob([raw], { type: 'text/plain;charset=utf-8' });
    const url = URL.createObjectURL(blob);
    const a = document.createElement('a');
    a.href = url;
    a.download = downloadFilename;
    a.click();
    URL.revokeObjectURL(url);
  };

  const scrollToBottom = () => {
    if (scrollRef.current) {
      scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
    }
  };

  return (
    <div className="rounded-lg border border-border bg-panel overflow-hidden">
      {/* Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border bg-canvas/70 px-3 py-2">
        <div className="min-w-0 flex items-center gap-2">
          <span className="text-xs font-medium text-foreground">{title}</span>
          {subtitle && <span className="text-xs text-muted font-mono truncate">{subtitle}</span>}
          <span className="text-[11px] font-mono text-muted">
            {search.trim()
              ? `${filtered.length} / ${lines.length} lines`
              : `${lines.length} lines`}
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-2">
          {headerActions}

          <div className="relative">
            <Search className="pointer-events-none absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted" />
            <input
              type="text"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Filter logs..."
              aria-label="Filter logs"
              className="w-40 sm:w-48 rounded border border-border bg-panel pl-7 pr-6 py-1 text-xs text-foreground placeholder:text-muted focus:outline-none focus:border-foreground/40"
            />
            {search && (
              <button
                type="button"
                onClick={() => setSearch('')}
                aria-label="Clear filter"
                className="absolute right-1.5 top-1/2 -translate-y-1/2 text-muted hover:text-foreground cursor-pointer"
              >
                <X className="h-3 w-3" />
              </button>
            )}
          </div>

          <button
            type="button"
            onClick={scrollToBottom}
            title="Scroll to bottom"
            className="inline-flex items-center gap-1 rounded border border-border bg-panel px-2 py-1 text-xs text-muted hover:text-foreground cursor-pointer"
          >
            <ArrowDownToLine className="h-3.5 w-3.5" />
          </button>

          <button
            type="button"
            onClick={handleCopy}
            disabled={filtered.length === 0}
            title="Copy logs"
            className="inline-flex items-center gap-1 rounded border border-border bg-panel px-2 py-1 text-xs text-muted hover:text-foreground disabled:opacity-40 cursor-pointer"
          >
            {copied ? <Check className="h-3.5 w-3.5 text-status-healthy" /> : <Copy className="h-3.5 w-3.5" />}
            <span className="hidden sm:inline">Copy</span>
          </button>

          <button
            type="button"
            onClick={handleDownload}
            disabled={filtered.length === 0}
            title="Download .log"
            className="inline-flex items-center gap-1 rounded border border-border bg-panel px-2 py-1 text-xs text-muted hover:text-foreground disabled:opacity-40 cursor-pointer"
          >
            <Download className="h-3.5 w-3.5" />
            <span className="hidden sm:inline">.log</span>
          </button>
        </div>
      </div>

      {/* 128 KB Truncation banner */}
      {truncated && (
        <div className="flex items-center gap-2 border-b border-amber-200 bg-amber-50 px-3 py-2 text-xs text-amber-900">
          <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-status-deploying" />
          <span>
            Build log exceeded the 128 KB PostgreSQL storage cap. Earlier lines were truncated.
          </span>
        </div>
      )}

      {/* Log viewport */}
      <div
        ref={scrollRef}
        className={cn(
          'overflow-auto bg-canvas/40 font-mono text-xs leading-relaxed',
          maxHeightClass,
        )}
      >
        {isLoading ? (
          <div className="p-4 space-y-2">
            <div className="h-3.5 w-3/4 rounded bg-border/60" />
            <div className="h-3.5 w-1/2 rounded bg-border/50" />
            <div className="h-3.5 w-5/6 rounded bg-border/60" />
          </div>
        ) : filtered.length === 0 ? (
          <div className="p-6 text-center text-muted">
            {search.trim() ? `No log lines match "${search}".` : emptyMessage}
          </div>
        ) : (
          <table className="w-full border-collapse">
            <tbody>
              {filtered.map((line, index) => {
                const isError = ERROR_LINE_RE.test(line.text);
                const isWarn = !isError && WARN_LINE_RE.test(line.text);
                return (
                  <tr
                    key={line.id}
                    className={cn(
                      'border-l-2 border-transparent hover:bg-border/25 [content-visibility:auto] [contain-intrinsic-size:20px]',
                      isError && 'border-l-accent bg-red-50/70 text-red-900',
                      isWarn && 'border-l-status-deploying bg-amber-50/40',
                    )}
                  >
                    <td className="select-none px-3 py-0.5 text-right text-[11px] text-muted/70 align-top w-10">
                      {index + 1}
                    </td>
                    {line.timestamp && (
                      <td className="select-none whitespace-nowrap pr-3 py-0.5 text-[11px] text-muted align-top">
                        {line.timestamp}
                      </td>
                    )}
                    <td className="whitespace-pre-wrap break-all pr-4 py-0.5 text-foreground">
                      {line.text || ' '}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        )}
      </div>
    </div>
  );
}
