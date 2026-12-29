export const SECTION_KINDS = ["breaking", "feat", "fix", "docs", "chore", "other"];

const SECTION_HEADING_MAP = new Map([
  ["breaking changes", "breaking"],
  ["破坏性变更", "breaking"],
  ["features", "feat"],
  ["新功能", "feat"],
  ["bug fixes", "fix"],
  ["问题修复", "fix"],
  ["documentation", "docs"],
  ["文档更新", "docs"],
  ["文档", "docs"],
  ["maintenance & ci", "chore"],
  ["维护与 ci", "chore"],
  ["维护与构建", "chore"],
  ["other changes", "other"],
  ["其他变更", "other"],
]);

const RELEASE_HEADER_RE = /^## \[([^\]]+)\](?:\s*-\s*(\S+))?\s*$/;
const SECTION_HEADER_RE = /^###\s+(.+?)\s*$/;
const SCOPE_RE = /^\*\*([^*]+?)(?:[:：]\*\*|\*\*[:：])\s*(.*)$/;
const TRAILING_COMMIT_RE = /\s*\(\[([0-9a-f]{7,40})\]\((https?:\/\/[^)\s]+)\)\)\s*$/i;
const COMPARE_RE =
  /^\*\*(Full Changelog|Commits|完整变更对比|提交记录)\*\*\s*[:：]\s*(?:<([^>]+)>|(\S+))\s*$/i;
const INLINE_TOKEN_RE = /(`[^`]+`|\[[^\]]+\]\((?:https?:\/\/|\.?\/)[^)\s]+\))/g;

function mapSectionKind(heading) {
  return SECTION_HEADING_MAP.get(heading.trim().toLowerCase()) ?? "other";
}

function escapeRegExp(text) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function createEmptyCounts() {
  return {
    breaking: 0,
    feat: 0,
    fix: 0,
    docs: 0,
    chore: 0,
    other: 0,
  };
}

/**
 * Parse inline Markdown code spans and safe links into declarative tokens
 * so UI components can render without raw HTML injection.
 */
export function parseInlineTokens(text) {
  if (!text) return [];
  const tokens = [];
  let lastIndex = 0;

  for (const match of text.matchAll(INLINE_TOKEN_RE)) {
    const start = match.index ?? 0;
    if (start > lastIndex) {
      tokens.push({ type: "text", value: text.slice(lastIndex, start) });
    }
    const raw = match[0];
    if (raw.startsWith("`") && raw.endsWith("`")) {
      tokens.push({ type: "code", value: raw.slice(1, -1) });
    } else {
      const linkMatch = /^\[([^\]]+)\]\(([^)\s]+)\)$/.exec(raw);
      if (linkMatch) {
        tokens.push({ type: "link", value: linkMatch[1], href: linkMatch[2] });
      } else {
        tokens.push({ type: "text", value: raw });
      }
    }
    lastIndex = start + raw.length;
  }

  if (lastIndex < text.length) {
    tokens.push({ type: "text", value: text.slice(lastIndex) });
  }
  return tokens;
}

function parseChangeItem(rawLine) {
  let body = rawLine.trim();
  let scope = null;
  let commit = null;

  const commitMatch = TRAILING_COMMIT_RE.exec(body);
  if (commitMatch) {
    commit = { short: commitMatch[1], url: commitMatch[2] };
    body = body.slice(0, commitMatch.index).trim();
  }

  const scopeMatch = SCOPE_RE.exec(body);
  if (scopeMatch) {
    scope = scopeMatch[1].trim();
    body = scopeMatch[2].trim();
  }

  return {
    scope,
    rawText: body,
    tokens: parseInlineTokens(body),
    commit,
  };
}

function parseReleaseBlock(version, date, lines) {
  const summaryLines = [];
  const sections = [];
  let currentSection = null;
  let compareUrl = null;
  let compareType = null;
  const counts = createEmptyCounts();

  for (const rawLine of lines) {
    const line = rawLine.trim();
    if (!line) continue;

    const compareMatch = COMPARE_RE.exec(line);
    if (compareMatch) {
      const label = compareMatch[1].toLowerCase();
      compareUrl = compareMatch[2] || compareMatch[3] || null;
      compareType = label === "commits" || label === "提交记录" ? "commits" : "compare";
      continue;
    }

    const sectionMatch = SECTION_HEADER_RE.exec(line);
    if (sectionMatch) {
      const heading = sectionMatch[1].trim();
      currentSection = {
        kind: mapSectionKind(heading),
        title: heading,
        items: [],
      };
      sections.push(currentSection);
      continue;
    }

    if (!currentSection) {
      const cleaned = line.replace(/^>\s?/, "").trim();
      if (cleaned) summaryLines.push(cleaned);
      continue;
    }

    if (line.startsWith("- ") || line.startsWith("* ")) {
      const item = parseChangeItem(line.slice(2));
      currentSection.items.push(item);
      counts[currentSection.kind] += 1;
    } else if (currentSection.items.length > 0) {
      // Continuation line for the previous bullet.
      const prev = currentSection.items[currentSection.items.length - 1];
      const merged = `${prev.rawText} ${line}`.trim();
      prev.rawText = merged;
      prev.tokens = parseInlineTokens(merged);
    }
  }

  const nonEmptySections = sections.filter((section) => section.items.length > 0);
  const totalChanges = SECTION_KINDS.reduce((sum, kind) => sum + counts[kind], 0);
  const summary = summaryLines.join(" ").trim();

  return {
    version,
    semver: version.replace(/^v/i, ""),
    date: date || "",
    summary,
    summaryTokens: parseInlineTokens(summary),
    sections: nonEmptySections,
    compareUrl,
    compareType,
    counts,
    totalChanges,
  };
}

/**
 * Parse a Keep-a-Changelog style EN or ZH markdown file into structured releases.
 */
export function parseChangelog(markdown, locale = "en") {
  const normalized = (markdown ?? "").replace(/\r\n/g, "\n");
  const lines = normalized.split("\n");

  let title = locale === "zh" ? "更新日志" : "Changelog";
  const introLines = [];
  const releases = [];

  let activeHeader = null;
  let activeLines = [];

  const flushRelease = () => {
    if (!activeHeader) return;
    releases.push(parseReleaseBlock(activeHeader.version, activeHeader.date, activeLines));
    activeHeader = null;
    activeLines = [];
  };

  for (const line of lines) {
    const trimmed = line.trim();
    const releaseMatch = RELEASE_HEADER_RE.exec(trimmed);
    if (releaseMatch) {
      flushRelease();
      activeHeader = {
        version: releaseMatch[1].trim(),
        date: (releaseMatch[2] || "").trim(),
      };
      continue;
    }

    if (activeHeader) {
      activeLines.push(line);
      continue;
    }

    if (trimmed.startsWith("# ") && introLines.length === 0) {
      title = trimmed.slice(2).trim();
    } else if (trimmed) {
      introLines.push(trimmed);
    }
  }

  flushRelease();

  return {
    title,
    intro: introLines.join("\n"),
    releases,
  };
}

/**
 * Return the trimmed body inside `## [<tag>] ...` up to the next release heading or EOF.
 */
export function extractReleaseBody(markdown, tag) {
  if (!markdown || !tag) return null;
  const lines = markdown.replace(/\r\n/g, "\n").split("\n");
  let inside = false;
  const bodyLines = [];

  for (const line of lines) {
    const releaseMatch = RELEASE_HEADER_RE.exec(line.trim());
    if (releaseMatch) {
      if (inside) break;
      if (releaseMatch[1].trim() === tag) {
        inside = true;
      }
      continue;
    }
    if (inside) {
      bodyLines.push(line);
    }
  }

  if (!inside) return null;
  const body = bodyLines.join("\n").trim();
  return body.length > 0 ? body : null;
}
