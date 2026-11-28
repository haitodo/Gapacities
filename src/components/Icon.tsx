import React from "react";
import {
  Archive,
  BookMarked,
  BookOpen,
  Bookmark,
  Briefcase,
  Calendar,
  Camera,
  CheckSquare,
  Code2,
  Compass,
  Cpu,
  Database,
  FileText,
  Film,
  Filter,
  Flame,
  Folder,
  Globe,
  Hash,
  Heart,
  Home,
  Image,
  Inbox,
  Layers,
  Lightbulb,
  Link2,
  MapPin,
  MessageSquare,
  Music,
  Network,
  NotebookPen,
  Paperclip,
  Quote,
  Rocket,
  Shield,
  Sparkles,
  Star,
  Tag,
  Terminal,
  Trash2,
  User,
  Users,
  Zap,
} from "lucide-react";

const ICON_MAP: Record<string, React.ComponentType<{ size?: number; strokeWidth?: number; className?: string; style?: React.CSSProperties }>> = {
  sparkles: Sparkles,
  calendar: Calendar,
  "file-text": FileText,
  rocket: Rocket,
  lightbulb: Lightbulb,
  "book-open": BookOpen,
  "book-marked": BookMarked,
  user: User,
  users: Users,
  globe: Globe,
  "check-square": CheckSquare,
  compass: Compass,
  layers: Layers,
  filter: Filter,
  tag: Tag,
  hash: Hash,
  network: Network,
  trash: Trash2,
  folder: Folder,
  code: Code2,
  flame: Flame,
  heart: Heart,
  home: Home,
  star: Star,
  briefcase: Briefcase,
  cpu: Cpu,
  music: Music,
  film: Film,
  camera: Camera,
  bookmark: Bookmark,
  archive: Archive,
  database: Database,
  image: Image,
  inbox: Inbox,
  link: Link2,
  "map-pin": MapPin,
  message: MessageSquare,
  notebook: NotebookPen,
  paperclip: Paperclip,
  quote: Quote,
  shield: Shield,
  terminal: Terminal,
  zap: Zap,
};

import { CAPACITIES_PALETTE, getTypeIconColor } from "../utils/palette";

export const AVAILABLE_ICONS = Object.keys(ICON_MAP);

export const CURATED_COLORS = CAPACITIES_PALETTE.map((c) => c.hex);

interface StudioIconProps {
  name?: string | null;
  size?: number;
  color?: string;
  rawColor?: boolean;
  strokeWidth?: number;
  className?: string;
}

export const StudioIcon: React.FC<StudioIconProps> = ({
  name,
  size = 15,
  color,
  rawColor = false,
  strokeWidth = 1.85,
  className,
}) => {
  const Comp = (name && ICON_MAP[name]) || FileText;
  const resolvedColor =
    color && !rawColor && color.startsWith("#") ? getTypeIconColor(color) : color;
  return (
    <Comp
      size={size}
      strokeWidth={strokeWidth}
      className={className}
      style={resolvedColor ? { color: resolvedColor } : undefined}
    />
  );
};
