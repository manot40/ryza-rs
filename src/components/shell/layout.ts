// Layout breakpoints shared by the shell and its hosts.

import { windowSize } from 'nsh';

/** Window width (points) from which the shell switches to its wide layout (right-hand view sheet). */
export const WIDE_BREAKPOINT = 672;
export const isWide = () => windowSize().width >= WIDE_BREAKPOINT;

export const EXTRA_WIDE_BREAKPOINT = 1280;
export const isExtraWide = () => windowSize().width >= EXTRA_WIDE_BREAKPOINT;
