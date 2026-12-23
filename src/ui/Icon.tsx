// The app's one icon family: Lucide, drawn by `nsh-icon` in the text color
// around it (a `text-*` theme class). Never use text glyphs or emoji as icons.
import { Icon as NshIcon } from 'nsh-icon';
import {
  AlarmClock,
  ArrowLeft,
  Armchair,
  Bed,
  BookOpen,
  Brain,
  CalendarCheck,
  Cat,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  ChevronsLeft,
  ChevronsRight,
  CircleCheck,
  Clock,
  Cog,
  Coins,
  Download,
  Ellipsis,
  Eye,
  EyeOff,
  FileMusic,
  Fullscreen,
  Gauge,
  Gift,
  Hand,
  Headphones,
  House,
  ListChecks,
  Lock,
  Map,
  MapPin,
  Menu,
  MessageCircle,
  Mic,
  MicOff,
  Minimize,
  Minus,
  Moon,
  Package,
  Pencil,
  PersonStanding,
  Pin,
  PinOff,
  Play,
  Plus,
  RotateCcw,
  RotateCcwClock,
  RotateCw,
  Search,
  Send,
  Ship,
  Shirt,
  ShoppingBag,
  Shuffle,
  Sparkles,
  Square,
  Star,
  Sun,
  Sunrise,
  Sunset,
  Trash,
  Trophy,
  Upload,
  Users,
  VolumeX,
  X,
  Zap,
  FaceSlightlySmiling,
} from 'nsh-icon-lucide';

/** Lucide icon (an SVG `data:` URI drawn in `currentColor`) per app icon name. */
const ICONS = {
  bag: ShoppingBag,
  cat: Cat,
  coins: Coins,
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
  settings: Cog,
  history: RotateCcwClock,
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
  'rotate-ccw': RotateCcw,
  send: Send,
  square: Square,
  star: Star,
  trophy: Trophy,
  'volume-x': VolumeX,
  plus: Plus,
  minus: Minus,
  pencil: Pencil,
  trash: Trash,
  pin: Pin,
  'pin-off': PinOff,
  search: Search,
  lock: Lock,
  house: House,
  bed: Bed,
  'arrow-left': ArrowLeft,
  check: Check,
  'circle-check': CircleCheck,
  clock: Clock,
  download: Download,
  upload: Upload,
  users: Users,
  eye: Eye,
  'eye-off': EyeOff,
  'file-music': FileMusic,
  fullscreen: Fullscreen,
  minimize: Minimize,
  shuffle: Shuffle,
  smile: FaceSlightlySmiling,
  ship: Ship,
  hand: Hand,
  headphones: Headphones,
  armchair: Armchair,
  'person-standing': PersonStanding,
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
