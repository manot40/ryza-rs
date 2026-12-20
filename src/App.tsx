// Entry point: binds Rust-owned state, then mounts the adaptive shell.
import { mount } from 'nsh';
import { Window } from 'nsh/desktop';
import { AppShell } from './components/shell/AppShell';
import { bindCoreState } from './state/game-loop';
import { toast } from './state/toast';

function App() {
  bindCoreState().catch((error: unknown) => toast.error(String(error)));
  return <AppShell />;
}

mount(() => <Window id="main">{App}</Window>);
