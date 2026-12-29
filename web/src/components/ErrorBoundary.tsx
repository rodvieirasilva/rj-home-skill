import { Component, type ErrorInfo, type ReactNode } from 'react';
import { getCorrelationContext, logEvent } from '../lib/logger';

interface Props {
  children: ReactNode;
  fallbackTitle: string;
  retryLabel: string;
}

interface State {
  hasError: boolean;
  message: string;
  requestId: string | null;
}

export class ErrorBoundary extends Component<Props, State> {
  state: State = { hasError: false, message: '', requestId: null };

  static getDerivedStateFromError(error: Error): State {
    return {
      hasError: true,
      message: error.message || 'Unexpected UI error',
      requestId: getCorrelationContext().requestId,
    };
  }

  componentDidCatch(error: Error, info: ErrorInfo): void {
    logEvent('error', 'ui_error_boundary', {
      message: error.message,
      stack: info.componentStack?.slice(0, 300),
    });
  }

  render() {
    if (this.state.hasError) {
      return (
        <div role="alert" className="ui-card p-6 my-4 text-center space-y-3">
          <h2 className="text-base font-semibold text-red-600 dark:text-red-400">
            {this.props.fallbackTitle}
          </h2>
          <p className="text-sm text-slate-600 dark:text-slate-400">{this.state.message}</p>
          {this.state.requestId && (
            <p className="text-xs font-mono text-slate-500">request_id: {this.state.requestId}</p>
          )}
          <button
            type="button"
            className="ui-btn-primary"
            onClick={() => this.setState({ hasError: false, message: '', requestId: null })}
          >
            {this.props.retryLabel}
          </button>
        </div>
      );
    }
    return this.props.children;
  }
}
