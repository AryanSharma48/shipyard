import { useDeferredValue, useEffect, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import { Alert } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { Input } from '@/components/ui/input';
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
  }, [filtered.length, autoFollow, visibleLines]);

  const handleScroll = () => {
    const el = scrollRef.current;
    if (!el) return;
    const atBottom = el.scrollHeight - el.scrollTop - el.clientHeight <= 8;
    setAutoFollow(atBottom);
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
    const reduceMotion =
      typeof window !== 'undefined' &&
      typeof window.matchMedia === 'function' &&
      window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    if (typeof el.scrollTo === 'function') {
      el.scrollTo({ top: el.scrollHeight, behavior: reduceMotion ? 'auto' : 'smooth' });
    } else {
      el.scrollTop = el.scrollHeight;
    }
  };

  const viewportHeight = visibleLines * LOG_ROW_HEIGHT_PX;

  return (
    <div className="overflow-hidden rounded-card border border-border bg-panel shadow-card">
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-border bg-canvas/70 px-3.5 py-2">
        <div className="flex min-w-0 items-center gap-2">
          <span className="text-xs font-semibold tracking-tight text-foreground">{title}</span>
          {isLive && (
            <span className="inline-flex items-center gap-1.5 rounded-full border border-border-strong bg-panel px-2 py-0.5 text-[10px] font-medium text-foreground">
              <span className="h-1.5 w-1.5 shrink-0 rounded-full bg-status-healthy" />
              Live
            </span>
          )}
          {subtitle && (
            <span className="truncate font-mono text-[11px] text-muted">{subtitle}</span>
          )}
          <span className="font-mono text-[11px] tabular-nums text-muted">
            {search.trim() ? `${filtered.length} / ${lines.length} lines` : `${lines.length} lines`}
          </span>
        </div>

        <div className="flex flex-wrap items-center gap-1.5">
          {headerActions}

          <div className="relative">
            <Input
              type="text"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Filter logs..."
              aria-label="Filter logs"
              className="h-8 w-40 py-1 pr-7 text-xs sm:w-48"
            />
            {search && (
              <button
                type="button"
                onClick={() => setSearch('')}
                aria-label="Clear filter"
                className="absolute right-2 top-1/2 -translate-y-1/2 text-sm text-muted hover:text-foreground"
              >
                ×
              </button>
            )}
          </div>

          <Button
            variant="secondary"
            size="sm"
            onClick={scrollToBottom}
            title="Scroll to bottom"
            aria-label="Scroll to bottom"
          >
            Bottom
          </Button>

          <Button
            variant="secondary"
            size="sm"
            onClick={handleCopy}
            disabled={filtered.length === 0}
            title="Copy logs"
          >
            {copied ? 'Copied' : 'Copy'}
          </Button>

          <Button
            variant="secondary"
            size="sm"
            onClick={handleDownload}
            disabled={filtered.length === 0}
            title="Download .log"
          >
            .log
          </Button>
        </div>
      </div>

      {truncated && (
        <Alert
          variant="warning"
          className="rounded-none border-x-0 border-t-0 px-3.5 py-2"
        >
          Build log exceeded the 128 KB PostgreSQL storage cap. Earlier lines were truncated.
        </Alert>
      )}

      <div className="relative bg-panel">
        <div
          ref={scrollRef}
          onScroll={handleScroll}
          data-testid="log-viewport"
          style={maxHeightClass ? undefined : { height: `${viewportHeight}px` }}
          className={cn(
            'overflow-x-auto overflow-y-auto bg-panel font-mono text-xs',
            maxHeightClass,
          )}
        >
          {isLoading ? (
            <div className="space-y-2.5 p-4">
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
                          'transition-colors duration-150 hover:bg-canvas',
                          isError && 'bg-danger-surface text-danger-ink',
                          isWarn && 'bg-warning-surface',
                          shouldAnimate && 'animate-log-row-in',
                        )}
                      >
                        <td className="w-11 select-none border-r border-border/50 px-3 py-0.5 text-right align-top text-[11px] leading-6 tabular-nums text-muted">
                          {index + 1}
                        </td>
                        {line.timestamp && (
                          <td className="select-none whitespace-nowrap py-0.5 pl-3 pr-2 align-top text-[11px] leading-6 tabular-nums text-muted">
                            {line.timestamp}
                          </td>
                        )}
                        <td className="whitespace-pre-wrap break-all py-0.5 pl-3 pr-4 leading-6 text-foreground">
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
