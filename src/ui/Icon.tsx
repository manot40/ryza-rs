// The app's one icon family: Lucide, drawn by `nsh-icon` in the text color
// around it (a `text-*` theme class). Never use text glyphs or emoji as icons.
import { Icon as NshIcon } from 'nsh-icon';
import {
  AlarmClock,
  ArrowDown,
  ArrowLeft,
  ArrowRight,
  ArrowUp,
  Bed,
  BookOpen,
  Brain,
  CalendarCheck,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  ChevronsLeft,
  ChevronsRight,
  CircleCheck,
  Clock,
  Coins,
  Ellipsis,
  Eye,
  EyeOff,
  Gauge,
  Gift,
  Hand,
  Headphones,
  History,
  House,
  Languages,
  ListChecks,
  Lock,
  Map,
  MapPin,
  Menu,
  MessageCircle,
  Mic,
  MicOff,
  Minus,
  Moon,
  Package,
  Pencil,
  Pin,
  PinOff,
  Play,
  Plus,
  RotateCw,
  Search,
  Send,
  Ship,
  Shirt,
  Shuffle,
  SlidersHorizontal,
  Smile,
  Sparkles,
  Square,
  Star,
  Sun,
  Sunrise,
  Sunset,
  Trash2,
  Trophy,
  Upload,
  User,
  Users,
  Volume2,
  VolumeX,
  X,
  Zap,
  ZoomIn,
  ZoomOut,
} from 'nsh-icon-lucide';

/** Lucide icon (an SVG `data:` URI drawn in `currentColor`) per app icon name. */
const ICONS = {
  menu: Menu,
  x: X,
  'chevron-left': ChevronLeft,
  'chevron-right': ChevronRight,
  'chevrons-left': ChevronsLeft,
  'chevrons-right': ChevronsRight,
  'map-pin': MapPin,
  'message-circle': MessageCircle,
  map: Map,
  'list-checks': ListChecks,
  user: User,
  settings: SlidersHorizontal,
  history: History,
  'book-open': BookOpen,
  'alarm-clock': AlarmClock,
  'calendar-check': CalendarCheck,
  shirt: Shirt,
  gift: Gift,
  sun: Sun,
  sunrise: Sunrise,
  sunset: Sunset,
  moon: Moon,
  zap: Zap,
  coins: Coins,
  ellipsis: Ellipsis,
  sparkles: Sparkles,
  brain: Brain,
  'chevron-down': ChevronDown,
  'chevron-up': ChevronUp,
  gauge: Gauge,
  mic: Mic,
  'mic-off': MicOff,
  package: Package,
  play: Play,
  'rotate-cw': RotateCw,
  send: Send,
  square: Square,
  star: Star,
  trophy: Trophy,
  'volume-2': Volume2,
  'volume-x': VolumeX,
  plus: Plus,
  minus: Minus,
  pencil: Pencil,
  trash: Trash2,
  pin: Pin,
  'pin-off': PinOff,
  search: Search,
  lock: Lock,
  house: House,
  bed: Bed,
  'zoom-in': ZoomIn,
  'zoom-out': ZoomOut,
  'arrow-up': ArrowUp,
  'arrow-down': ArrowDown,
  'arrow-left': ArrowLeft,
  'arrow-right': ArrowRight,
  check: Check,
  'circle-check': CircleCheck,
  clock: Clock,
  upload: Upload,
  users: Users,
  eye: Eye,
  'eye-off': EyeOff,
  shuffle: Shuffle,
  smile: Smile,
  ship: Ship,
  hand: Hand,
  languages: Languages,
  headphones: Headphones,
} as const satisfies Record<string, string>;

/** Every icon the app can draw. */
export type IconName = keyof typeof ICONS;

/** Text-color class per theme role (literal class names so the style scan finds them). */
const COLOR_CLASS = {
  foreground: 'text-foreground',
  'muted-foreground': 'text-muted-foreground',
  primary: 'text-primary',
  'primary-foreground': 'text-primary-foreground',
  secondary: 'text-secondary',
  'secondary-foreground': 'text-secondary-foreground',
  accent: 'text-accent',
  destructive: 'text-destructive',
  'destructive-foreground': 'text-destructive-foreground',
  gold: 'text-gold',
  ember: 'text-ember',
  leaf: 'text-leaf',
  'sidebar-foreground': 'text-sidebar-foreground',
  'sidebar-primary': 'text-sidebar-primary',
} as const;

/** Color tokens an icon may take (theme roles, never raw colors). */
export type IconColor = keyof typeof COLOR_CLASS;

const SVG_DATA_URI_PREFIX = 'data:image/svg+xml,';

/**
 * SVG document of `name` for `nsh/mobile`'s `TabBar`, which tints it itself
 * (only its alpha counts, so `currentColor` is as good as any stroke color).
 */
export function iconSvg(name: IconName): string {
  return decodeURIComponent(ICONS[name].slice(SVG_DATA_URI_PREFIX.length));
}

/** A decorative Lucide icon, `size` points square, drawn in the theme token `color`. */
export function Icon(props: { name: IconName; size?: number; color?: IconColor; strokeWidth?: number }) {
  return (
    <NshIcon
      icon={ICONS[props.name]}
      size={props.size ?? 20}
      strokeWidth={props.strokeWidth}
      class={COLOR_CLASS[props.color ?? 'foreground']}
    />
  );
}
