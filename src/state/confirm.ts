// Promise-based confirmation dialog (UI-only state). `ConfirmHost` renders it.
import { signal } from 'nsh';

export interface ConfirmOptions {
  title: string;
  description?: string;
  confirmText?: string;
  cancelText?: string;
  /** Styles the confirm action as destructive. */
  destructive?: boolean;
}

const request = signal<ConfirmOptions | null>(null);
const display = signal<ConfirmOptions>({ title: '' });
let resolver: ((confirmed: boolean) => void) | null = null;

function settle(confirmed: boolean): void {
  const resolve = resolver;
  resolver = null;
  request.set(null);
  resolve?.(confirmed);
}

export const confirmDialog = {
  /** The dialog being asked, `null` while none is (reactive). */
  request,
  /** The last request, kept while the dialog fades out so its text does not blank (reactive). */
  display,
  /** Asks the user; resolves `true` on confirm, `false` on cancel or when another ask replaces it. */
  ask(options: ConfirmOptions | string, description?: string): Promise<boolean> {
    resolver?.(false);
    const next = typeof options === 'string' ? { title: options, description } : options;
    return new Promise<boolean>((resolve) => {
      resolver = resolve;
      display.set(next);
      request.set(next);
    });
  },
  confirm(): void {
    settle(true);
  },
  cancel(): void {
    settle(false);
  },
};
