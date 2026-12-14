import { useRef } from 'react';
import { useQuery } from '@tanstack/react-query';
import { queryKeys } from '@/lib/queryKeys';
import { api } from '@/services/api';

interface LiveCursor {
  buildId: string;
  content: string;
  offset: number;
  isLive: boolean;
}

/**
 * Fetches build logs and streams incremental deltas every 5s while the build
 * is active or CloudWatch reports `is_live`, then fetches the final archived snapshot.
 */
export function useBuildLogs(buildId?: string | null, isActive = false) {
  const liveCursorRef = useRef<LiveCursor | null>(null);

  return useQuery({
    queryKey: queryKeys.builds.logs(buildId ?? ''),
    queryFn: async () => {
      const id = buildId!;
      const cursor = liveCursorRef.current;
      const shouldUseOffset =
        cursor && cursor.buildId === id && cursor.isLive && (isActive || cursor.isLive);
      const useOffset = shouldUseOffset ? cursor.offset : 0;

      const res = await api.getBuildLogs(id, useOffset);

      if (res.is_live) {
        const mergedContent =
          useOffset > 0 && cursor
            ? res.content
              ? cursor.content
                ? `${cursor.content}\n${res.content}`
                : res.content
              : cursor.content
            : res.content;
        liveCursorRef.current = {
          buildId: id,
          content: mergedContent,
          offset: res.next_offset ?? useOffset,
          isLive: true,
        };
        return { ...res, content: mergedContent };
      }

      // Build just transitioned to finished while tailing: fetch full archived snapshot once.
      const finalLog = useOffset > 0 ? await api.getBuildLogs(id, 0) : res;
      liveCursorRef.current = {
        buildId: id,
        content: finalLog.content,
        offset: finalLog.next_offset ?? 0,
        isLive: false,
      };
      return finalLog;
    },
    enabled: Boolean(buildId),
    refetchInterval: (query) => (isActive || query.state.data?.is_live ? 5000 : false),
  });
}
