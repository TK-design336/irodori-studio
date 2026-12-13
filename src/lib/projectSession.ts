const SESSION_KEY = "irodori.projectSession.v1";
const SORT_KEY = "irodori.projectListSort.v1";

export type ProjectListSort = "name" | "updated";

export type ProjectSessionSnapshot = {
  names: string[];
  activeName: string | null;
};

export function loadProjectListSort(): ProjectListSort {
  try {
    const raw = localStorage.getItem(SORT_KEY);
    if (raw === "updated" || raw === "name") return raw;
  } catch {
    /* ignore */
  }
  return "name";
}

export function saveProjectListSort(sort: ProjectListSort): void {
  try {
    localStorage.setItem(SORT_KEY, sort);
  } catch {
    /* ignore */
  }
}

export function loadLastProjectSession(): ProjectSessionSnapshot | null {
  try {
    const raw = localStorage.getItem(SESSION_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<ProjectSessionSnapshot>;
    if (!Array.isArray(parsed.names)) return null;
    const names = parsed.names.filter(
      (n): n is string => typeof n === "string" && n.trim().length > 0,
    );
    if (names.length === 0) return null;
    const activeName =
      typeof parsed.activeName === "string" && names.includes(parsed.activeName)
        ? parsed.activeName
        : names[names.length - 1];
    return { names, activeName };
  } catch {
    return null;
  }
}

/** Persist only non-empty tab sets so "reopen last" still works after closing all. */
export function saveLastProjectSession(
  names: string[],
  activeName: string | null,
): void {
  const cleaned = names.map((n) => n.trim()).filter(Boolean);
  if (cleaned.length === 0) return;
  const active =
    activeName && cleaned.includes(activeName)
      ? activeName
      : cleaned[cleaned.length - 1];
  try {
    localStorage.setItem(
      SESSION_KEY,
      JSON.stringify({ names: cleaned, activeName: active } satisfies ProjectSessionSnapshot),
    );
  } catch {
    /* ignore */
  }
}
