/** Extract the base Minecraft version from vanilla or loader-derived version IDs. */
export function minecraftVersionFromId(versionId: string): string {
  const id = versionId.trim();
  const fabric = id.match(/^fabric-(\d+\.\d+(?:\.\d+)?)-/);
  if (fabric) return fabric[1];
  const forge = id.match(/^(\d+\.\d+(?:\.\d+)?)-forge-/);
  if (forge) return forge[1];
  const legacyNeo = id.match(/^(\d+\.\d+(?:\.\d+)?)-neoforge-/);
  if (legacyNeo) return legacyNeo[1];
  const neo = id.match(/^neoforge-(\d{2})\.(\d{1,2})(?:\.(\d+))?/);
  if (neo) {
    const major = Number(neo[1]);
    const minor = Number(neo[2]);
    return major === 21 && minor === 0 ? '1.21' : `1.${major}.${minor}`;
  }
  return id;
}

/** Minimum Java major required by a given Minecraft version (or derived version ID). */
export function requiredJavaMajor(mcVersion: string): number {
  const parts = minecraftVersionFromId(mcVersion).split('.').map((n) => parseInt(n, 10));
  const major = parts[0] ?? 1;
  const minor = parts[1] ?? 0;
  const patch = parts[2] ?? 0;
  if (major >= 26) return 25; // Mojang 26.x (java-runtime-epsilon)
  if (major > 1) return 21;
  if (minor > 20 || (minor === 20 && patch >= 5)) return 21;
  if (minor >= 18) return 17;
  if (minor >= 17) return 16;
  return 8;
}
