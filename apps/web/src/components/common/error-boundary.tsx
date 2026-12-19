import { Component, type ErrorInfo, type ReactNode } from 'react';
import { Alert } from '@/components/ui/alert';
import { Button } from '@/components/ui/button';
import { Panel } from '@/components/ui/panel';

interface ErrorBoundaryProps {
  children: ReactNode;
  fallbackTitle?: string;
}

interface ErrorBoundaryState {
  hasError: boolean;
  message: string;
}

export class ErrorBoundary extends Component<ErrorBoundaryProps, ErrorBoundaryState> {
  state: ErrorBoundaryState = {
    hasError: false,
    message: '',
  };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return {
      hasError: true,
      message: error?.message || 'An unexpected rendering error occurred.',
    };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error('Shipyard UI ErrorBoundary caught error:', error, info.componentStack);
  }

  private handleReset = () => {
    this.setState({ hasError: false, message: '' });
  };

  render() {
    if (this.state.hasError) {
      return (
        <div className="flex min-h-[320px] items-center justify-center p-6">
          <Panel
            role="alert"
            className="w-full max-w-md space-y-4 p-6"
          >
            <h2 className="font-serif text-xl font-medium tracking-[-0.015em] text-foreground">
              {this.props.fallbackTitle ?? 'Something went wrong'}
            </h2>
            <Alert variant="danger" className="break-words font-mono">
              {this.state.message}
            </Alert>
            <div className="flex items-center gap-2">
              <Button variant="secondary" size="sm" onClick={this.handleReset}>
                Try again
              </Button>
              <Button variant="primary" size="sm" onClick={() => window.location.reload()}>
                Reload page
              </Button>
            </div>
          </Panel>
        </div>
      );
    }

    return this.props.children;
  }
}
