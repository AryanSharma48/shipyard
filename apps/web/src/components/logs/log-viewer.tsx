import { useDeferredValue, useEffect, useMemo, useRef, useState } from 'react';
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
  isLive?: boolean;
  visibleLines?: number;
  emptyMessage?: string;
  downloadFilename?: string;
  maxHeightClass?: string;
  headerActions?: React.ReactNode;
}

const LOG_ROW_HEIGHT_PX = 28;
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
  isLive = false,
  visibleLines = 10,
  emptyMessage = 'No log output yet.',
  downloadFilename = 'shipyard.log',
  maxHeightClass,
  headerActions,
}: LogViewerProps) {
  const [search, setSearch] = useState('');
  const deferredSearch = useDeferredValue(search);
  const [copied, setCopied] = useState(false);
  const [autoFollow, setAutoFollow] = useState(true);
  const [hasHiddenTopLines, setHasHiddenTopLines] = useState(false);
  const scrollRef = useRef<HTMLDivElement | null>(null);

  // Track which line index is newly appended so only fresh live rows animate in.
  const prevLineCountRef = useRef(lines.length);
  const firstLineIdRef = useRef(lines[0]?.id);
  const [animateFromIndex, setAnimateFromIndex] = useState(lines.length);

  useEffect(() => {
    const firstId = lines[0]?.id;
    const isReset = firstId !== firstLineIdRef.current || lines.length < prevLineCountRef.current;
    if (isReset) {
      setAnimateFromIndex(lines.length);
    } else if (lines.length > prevLineCountRef.current) {
      setAnimateFromIndex(prevLineCountRef.current);
    }
    prevLineCountRef.current = lines.length;
    firstLineIdRef.current = firstId;
  }, [lines]);

  const filtered = useMemo(() => {
    const q = deferredSearch.trim().toLowerCase();
    if (!q) return lines;
    return lines.filter(
      (line) =>
        line.text.toLowerCase().includes(q) ||
        (line.timestamp && line.timestamp.toLowerCase().includes(q)),
    );
  }, [lines, deferredSearch]);

  // Keep viewport pinned to the newest rows (bottom-to-top feed) while autoFollow is active.
  useEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    if (autoFollow) {
      el.scrollTop = el.scrollHeight;
    }
    setHasHiddenTopLines(el.scrollTop > 2 || filtered.length > visibleLines);
  }, [filtered.length, autoFollow, visibleLines]);

  const handleScroll = () => {
    const el = scrollRef.current;
    if (!el) return;
    const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight <= 8;
    setAutoFollow(atBottom);
    setHasHiddenTopLines(el.scrollTop > 2);
  };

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
    setAutoFollow(true);
    const el = scrollRef.current;
    if (!el) return;
    if (typeof el.scrollTo === 'function') {
      el.scrollTo({ top: el.scrollHeight, behavior: 'smooth' });
    } else {
      el.scrollTop = el.scrollHeight;
    }
  };

  const hiddenCount = Math.max(0, filtered.length - visibleLines);
  const viewportHeight = visibleLines * LOG_ROW_HEIGHT_PX;

  return (
    <div className="rounded-lg border border-border bg-panel overflow-hidden shadow-[0_1px_2px_rgba(20,22,28,0.04)]">
      {/* Toolbar */}
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border bg-canvas/70 px-3.5 py-2">
        <div className="min-w-0 flex items-center gap-2">
          <span className="text-xs font-semibold tracking-tight text-foreground">{title}</span>
          {isLive && (
            <span className="inline-flex items-center gap-1.5 rounded-full border border-status-healthy/25 bg-status-healthy/10 px-2 py-0.5 text-[10px] font-medium text-status-healthy">
              <span className="h-1.5 w-1.5 rounded-full bg-status-healthy" />
              Live
            </span>
          )}
          {subtitle && (
            <span className="text-[11px] text-muted font-mono truncate">{subtitle}</span>
          )}
          <span className="text-[11px] font-mono tabular-nums text-muted">
            {search.trim()
              ? `${filtered.length} / ${lines.length} lines`
              : `${lines.length} lines`}
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          {headerActions}

          <div className="relative">
            <Search className="pointer-events-none absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted" />
            <input
              type="text"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Filter logs..."
              aria-label="Filter logs"
              className="h-7 w-40 sm:w-48 rounded-md border border-border bg-panel pl-7 pr-6 text-xs text-foreground placeholder:text-muted focus:outline-none focus:border-foreground/40"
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
            aria-label="Scroll to bottom"
            className={cn(
              'inline-flex h-7 items-center gap-1 rounded-md border px-2 text-xs transition-colors cursor-pointer',
              !autoFollow && filtered.length > visibleLines
                ? 'border-accent/40 bg-accent/10 text-accent'
                : 'border-border bg-panel text-muted hover:text-foreground',
            )}
          >
            <ArrowDownToLine className="h-3.5 w-3.5" />
          </button>

          <button
            type="button"
            onClick={handleCopy}
            disabled={filtered.length === 0}
            title="Copy logs"
            className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-panel px-2 text-xs text-muted hover:text-foreground disabled:opacity-40 cursor-pointer"
          >
            {copied ? (
              <Check className="h-3.5 w-3.5 text-status-healthy" />
            ) : (
              <Copy className="h-3.5 w-3.5" />
            )}
            <span className="hidden sm:inline">Copy</span>
          </button>

          <button
            type="button"
            onClick={handleDownload}
            disabled={filtered.length === 0}
            title="Download .log"
            className="inline-flex h-7 items-center gap-1 rounded-md border border-border bg-panel px-2 text-xs text-muted hover:text-foreground disabled:opacity-40 cursor-pointer"
          >
            <Download className="h-3.5 w-3.5" />
            <span className="hidden sm:inline">.log</span>
          </button>
        </div>
      </div>

      {/* 128 KB Truncation banner */}
      {truncated && (
        <div className="flex items-center gap-2 border-b border-amber-200 bg-amber-50 px-3.5 py-2 text-xs text-amber-900">
          <AlertTriangle className="h-3.5 w-3.5 shrink-0 text-status-deploying" />
          <span>
            Build log exceeded the 128 KB PostgreSQL storage cap. Earlier lines were truncated.
          </span>
        </div>
      )}

      {/* 10-line Vercel-style frame in Shipyard palette */}
      <div className="relative bg-panel">
        {/* Top fade mask hiding earlier lines above the 10-line window */}
        {hasHiddenTopLines && hiddenCount > 0 && (
          <div
            aria-hidden="true"
            data-testid="log-top-fade"
            className="pointer-events-none absolute inset-x-0 top-0 z-10 h-9 bg-gradient-to-b from-panel via-panel/85 to-transparent"
          />
        )}

        <div
          ref={scrollRef}
          onScroll={handleScroll}
          data-testid="log-viewport"
          style={maxHeightClass ? undefined : { height: `${viewportHeight}px` }}
          className={cn(
            'overflow-y-auto overflow-x-auto bg-panel font-mono text-xs',
            maxHeightClass,
          )}
        >
          {isLoading ? (
            <div className="p-4 space-y-2.5">
              <div className="h-3.5 w-3/4 rounded bg-border/60" />
              <div className="h-3.5 w-1/2 rounded bg-border/50" />
              <div className="h-3.5 w-5/6 rounded bg-border/60" />
            </div>
          ) : filtered.length === 0 ? (
            <div className="flex h-full items-center justify-center p-6 text-center text-muted">
              {search.trim() ? `No log lines match "${search}".` : emptyMessage}
            </div>
          ) : (
            <div className="flex min-h-full flex-col justify-end">
              <table className="w-full border-collapse">
                <tbody>
                  {filtered.map((line, index) => {
                    const isError = ERROR_LINE_RE.test(line.text);
                    const isWarn = !isError && WARN_LINE_RE.test(line.text);
                    const shouldAnimate = !deferredSearch.trim() && index >= animateFromIndex;
                    return (
                      <tr
                        key={line.id}
                        className={cn(
                          'border-l-2 border-transparent hover:bg-canvas transition-colors duration-100',
                          isError && 'border-l-status-failed bg-red-50/70 text-red-900',
                          isWarn && 'border-l-status-deploying bg-amber-50/40',
                          shouldAnimate && 'animate-log-row-in',
                        )}
                      >
                        <td className="select-none w-11 px-3 py-0.5 text-right text-[11px] leading-6 tabular-nums text-muted/65 align-top border-r border-border/50">
                          {index + 1}
                        </td>
                        {line.timestamp && (
                          <td className="select-none whitespace-nowrap pl-3 pr-2 py-0.5 text-[11px] leading-6 tabular-nums text-muted align-top">
                            {line.timestamp}
                          </td>
                        )}
                        <td className="whitespace-pre-wrap break-all pl-3 pr-4 py-0.5 leading-6 text-foreground">
                          {line.text || ' '}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </div>
    </div>
  );
}
