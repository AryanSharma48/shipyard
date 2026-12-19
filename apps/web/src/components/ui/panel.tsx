import type { HTMLAttributes } from 'react';
import { cn } from '@/lib/utils';

export function Panel({ className, ...props }: HTMLAttributes<HTMLDivElement>) {
  return (
    <div
      className={cn('rounded-card border border-border bg-panel shadow-card', className)}
      {...props}
    />
  );
}
