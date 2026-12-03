import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import { QueryClientProvider } from '@tanstack/react-query';
import { RouterProvider } from '@tanstack/react-router';
import { Toaster } from 'sonner';
import { ErrorBoundary } from '@/components/common/error-boundary';
import { queryClient } from '@/lib/queryClient';
import { router } from '@/router';
import './styles.css';

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <ErrorBoundary fallbackTitle="Shipyard encountered an unexpected error">
      <QueryClientProvider client={queryClient}>
        <RouterProvider router={router} />
        <Toaster position="bottom-right" richColors={false} />
      </QueryClientProvider>
    </ErrorBoundary>
  </StrictMode>,
);
