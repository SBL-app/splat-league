export type ModeId = "TW" | "SZ" | "TC" | "RM" | "CB";

export const MODES: readonly { id: ModeId; name: string }[] = [
  { id: "TW", name: "Guerre de territoire" },
  { id: "SZ", name: "Défense de zone" },
  { id: "TC", name: "Mission bazookarpe" },
  { id: "RM", name: "Expédition risquée" },
  { id: "CB", name: "Pluie de palourdes" },
];

export type StageId = string;

// Cartes multijoueur de Splatoon 3 (25), hors Salmon Run et Grand Splatlands Bowl (Tricolor Turf War uniquement).
export const STAGES: readonly { id: StageId; name: string }[] = [
  { id: "urchin-underpass", name: "Passage Turbot" },
  { id: "hammerhead-bridge", name: "Pont Esturgeon" },
  { id: "scorch-gorge", name: "Canyon aux colonnes" },
  { id: "eeltail-alley", name: "Banlieue Balibot" },
  { id: "undertow-spillway", name: "Réservoir Rigadelle" },
  { id: "mincemeat-metalworks", name: "Casse Rascasse" },
  { id: "hagglefish-market", name: "Marché Grefin" },
  { id: "sturgeon-shipyard", name: "Chantier Narval" },
  { id: "mahi-mahi-resort", name: "Club Ca$halot" },
  { id: "inkblot-art-academy", name: "Institut Calam'arts" },
  { id: "museum-d-alfonsino", name: "Galeries Guppy" },
  { id: "flounder-heights", name: "Lotissement Filament" },
  { id: "brinewater-springs", name: "Sources Sauret" },
  { id: "manta-maria", name: "Manta Maria" },
  { id: "humpback-pump-track", name: "Piste Méroule" },
  { id: "barnacle-and-dime", name: "Halles de Port-merlu" },
  { id: "crableg-capital", name: "Quartier Crabe-ciels" },
  { id: "shipshape-cargo-co", name: "Chaland Flétan" },
  { id: "robo-rom-en", name: "Arène Méca-ramen" },
  { id: "bluefin-depot", name: "Mine Marine" },
  { id: "marlin-airport", name: "Terminal Rorqual" },
  { id: "lemuria-hub", name: "Gare Aiguillat" },
  { id: "wahoo-world", name: "Parc Carapince" },
  { id: "umami-ruins", name: "Ruines Uma'mi" },
  { id: "makomart", name: "Supermarché Cétacé" },
];

const STAGE_IDS: ReadonlySet<string> = new Set(STAGES.map(s => s.id));

export function isStageId(x: string): x is StageId {
  return STAGE_IDS.has(x);
}
