export type HostMode = 'http' | 'tauri' | 'wasm';

export interface HostCapabilities {
  mode: HostMode;
  game_build: string;
  local_library: boolean;
  native_file_dialog: boolean;
}

export interface LibraryEntry {
  id: string;
  root: string;
  relative_path: string;
  display_name: string;
  extension: string;
  size_bytes: number;
}

export type RoundStatusKind = 'pending' | 'computing' | 'ready' | 'failed';

export interface RoundSummary {
  index: number;
  round: number;
  key: string;
  status: RoundStatusKind;
  ticks?: number;
  seed?: number;
  seed_source?: string;
  error?: string;
  warnings?: string[];
}

export interface SessionSummary {
  id: string;
  title: string;
  kind: string;
  producer: string;
  source_label: string;
  single_round: boolean;
  warnings: string[];
  rounds: RoundSummary[];
}

export interface CoreOfficer {
  key: string;
}

export interface CoreSummary {
  seat: 'blue' | 'red';
  begin: number | null;
  maximum: number | null;
  damage: number;
  supply: number;
  officers?: CoreOfficer[];
}

export interface Timeline {
  schema: string;
  schema_version: number;
  producer: string;
  round: number;
  ticks: number;
  ticks_per_second: number;
  cores: [CoreSummary, CoreSummary];
  [key: string]: unknown;
}

export interface RoundTimelinePayload {
  session_id: string;
  index: number;
  round: number;
  producer: string;
  seed?: number;
  seed_source?: string;
  warnings?: string[];
  timeline: Timeline;
}

export interface CatalogUnit {
  id: number;
  deployable?: boolean;
  domain: 'ground' | 'air';
  size?: string;
  max_life: number;
  move_speed: number;
  rotate_speed?: number;
  collision_radius?: number;
  research_limit?: number;
  footprint?: { width: number; depth: number };
  formation?: {
    members: number;
    slot_size?: number;
    footprint?: { width: number; depth: number };
  };
  price?: {
    supply: number;
    upgrade_supply: number;
    unlock_supply?: number;
    wears_equipment?: boolean;
  };
  experience?: {
    upgrade_exp?: number[];
    loot_exp?: number[];
  };
  reactor_score?: number[];
  attack: {
    base_damage: number;
    min_range?: number;
    range: number;
    splash_radius?: number;
    melee?: boolean;
    crosses_shields?: boolean;
    targets?: { ground: boolean; air: boolean };
    timing?: { interval: number };
    weapons?: {
      mode?: string;
      indices?: number[];
      per_skill?: number;
    };
    path?: {
      type: string;
      count?: number;
      speed?: number;
      interceptible?: boolean;
    };
  };
  localization?: { en?: string; zh?: string };
}

export interface CatalogTech {
  id: number;
  name: string;
  supply: number;
  localization?: { en?: string; zh?: string };
}

export interface CatalogNamedEntry {
  id: number;
  name?: string;
  localization?: { en?: string; zh?: string };
}

export interface CatalogJson {
  schema_version: number;
  build: string;
  units: Record<string, CatalogUnit>;
  technologies: Record<string, Record<string, CatalogTech>>;
  commander_skills?: Record<string, CatalogNamedEntry>;
  equipments?: Record<string, CatalogNamedEntry>;
  officers?: Record<string, CatalogNamedEntry>;
  energy_tower_skills?: Record<string, CatalogNamedEntry>;
  blueprints?: Record<string, CatalogNamedEntry>;
  maps?: Record<string, unknown>;
}
