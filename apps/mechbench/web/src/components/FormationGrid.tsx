import { useEffect, useMemo, useRef } from 'react';

interface SpritesGlobal {
  TEAMS: Array<{ accent: string; deep: string; light: string; rgb: string }>;
  SIZE: Record<string, [number, number]>;
  pose(): { team: unknown; t: number; level?: number; [key: string]: unknown };
  setScale(pxPerMetre: number): void;
  drawUnit(
    ctx: CanvasRenderingContext2D,
    kind: string,
    pose: unknown,
    radius: number,
    level?: number,
  ): void;
}

declare global {
  interface Window {
    Sprites?: SpritesGlobal;
  }
}

interface FormationGridProps {
  kind: string;
  width: number;
  depth: number;
  members: number;
  slotSize: number;
  level: number;
}

interface MemberPoint {
  x: number;
  y: number;
}

/**
 * Mirrors `crates/simulation/src/fight/deploy.rs::generate_formation_positions`
 * (unrotated, without random micro-jitter) on the native 10 m tactical grid.
 */
function computeFormationLayout(
  width: number,
  depth: number,
  members: number,
  slotSize: number,
) {
  const safeWidth = Math.max(10, width);
  const safeDepth = Math.max(10, depth);
  const safeMembers = Math.max(1, members);
  const safeSlot = Math.max(1, slotSize || safeWidth);
  const maxCols = Math.max(1, Math.floor(safeWidth / safeSlot));
  const rows = Math.max(1, Math.ceil(safeMembers / maxCols));

  const rowStep = safeDepth / rows;
  const colStep = safeWidth / maxCols;

  const points: MemberPoint[] = [];
  for (let row = 0; row < rows; row += 1) {
    const remaining = safeMembers - points.length;
    if (remaining <= 0) break;
    const cols = Math.min(maxCols, remaining);
    const y = row * rowStep + rowStep / 2;
    const occupiedWidth = cols * colStep;
    const startX = (safeWidth - occupiedWidth) / 2;
    for (let col = 0; col < cols; col += 1) {
      points.push({
        x: startX + col * colStep + colStep / 2,
        y,
      });
    }
  }

  return {
    w: safeWidth,
    d: safeDepth,
    rows,
    maxCols,
    gridCols: Math.max(1, Math.round(safeWidth / 10)),
    gridRows: Math.max(1, Math.round(safeDepth / 10)),
    rowStep,
    colStep,
    points,
  };
}

/**
 * Projects the unit's native 2D top-down sprite (`Sprites.drawUnit`) directly
 * onto its 10 m tactical formation grid.
 */
export function FormationGrid({
  kind,
  width,
  depth,
  members,
  slotSize,
  level,
}: FormationGridProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const layout = useMemo(
    () => computeFormationLayout(width, depth, members, slotSize),
    [width, depth, members, slotSize],
  );

  // Pick crisp CSS dimensions matching the native footprint aspect ratio.
  const boxSize = useMemo(() => {
    const maxW = 232;
    const maxH = 126;
    const ratio = layout.w / layout.d;
    let cssW = maxW;
    let cssH = cssW / ratio;
    if (cssH > maxH) {
      cssH = maxH;
      cssW = cssH * ratio;
    }
    return {
      w: Math.max(84, Math.round(cssW)),
      h: Math.max(66, Math.round(cssH)),
    };
  }, [layout.w, layout.d]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const dpr = Math.min(window.devicePixelRatio || 1, 3);
    const pad = 3;
    const totalW = boxSize.w + pad * 2;
    const totalH = boxSize.h + pad * 2;
    canvas.width = Math.round(totalW * dpr);
    canvas.height = Math.round(totalH * dpr);

    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, totalW, totalH);

    const sx = boxSize.w / layout.w;
    const sy = boxSize.h / layout.d;

    ctx.save();
    ctx.translate(pad, pad);

    // 1. Translucent tactical bay fill
    ctx.fillStyle = 'rgba(18, 36, 64, 0.62)';
    ctx.fillRect(0, 0, boxSize.w, boxSize.h);

    // 2. Per-member slot grid lines (matching the game's formation count grid)
    ctx.strokeStyle = 'rgba(130, 178, 232, 0.18)';
    ctx.lineWidth = 1;
    ctx.beginPath();
    for (let c = 1; c < layout.maxCols; c += 1) {
      const x = Math.round(c * layout.colStep * sx) + 0.5;
      ctx.moveTo(x, 0);
      ctx.lineTo(x, boxSize.h);
    }
    for (let r = 1; r < layout.rows; r += 1) {
      const y = Math.round(r * layout.rowStep * sy) + 0.5;
      ctx.moveTo(0, y);
      ctx.lineTo(boxSize.w, y);
    }
    ctx.stroke();

    // 3. 10 m footprint cell grid lines
    ctx.strokeStyle = 'rgba(156, 206, 255, 0.3)';
    ctx.lineWidth = 1;
    ctx.beginPath();
    for (let i = 1; i < layout.gridCols; i += 1) {
      const x = Math.round(i * 10 * sx) + 0.5;
      ctx.moveTo(x, 0);
      ctx.lineTo(x, boxSize.h);
    }
    for (let j = 1; j < layout.gridRows; j += 1) {
      const y = Math.round(j * 10 * sy) + 0.5;
      ctx.moveTo(0, y);
      ctx.lineTo(boxSize.w, y);
    }
    ctx.stroke();

    // 4. Project native 2D top-down unit sprites onto each member slot, or
    // draw clean geometric tokens when Sprites is unavailable.
    const Sprites = window.Sprites;
    const cellW = layout.colStep * sx;
    const cellH = layout.rowStep * sy;

    if (
      Sprites &&
      typeof Sprites.drawUnit === 'function' &&
      typeof Sprites.pose === 'function' &&
      Array.isArray(Sprites.TEAMS) &&
      Sprites.TEAMS[0]
    ) {
      const [sw, sh] = Sprites.SIZE?.[kind] || [10, 10];
      const spriteScale = Math.min(
        (cellW * 0.88) / Math.max(sw, 1),
        (cellH * 0.88) / Math.max(sh, 1),
      );
      const p = Sprites.pose();
      p.team = Sprites.TEAMS[0];
      p.t = 0.6;
      if (typeof Sprites.setScale === 'function') {
        Sprites.setScale(1 / Math.max(0.25, spriteScale * dpr));
      }

      for (const pt of layout.points) {
        const px = pt.x * sx;
        const py = pt.y * sy;
        ctx.save();
        ctx.translate(px, py);
        ctx.scale(spriteScale, spriteScale);
        if (kind === 'marksman') ctx.translate(-0.7, 2.2);
        if (kind === 'wasp') ctx.translate(0, -0.5);
        Sprites.drawUnit(ctx, kind, p, Math.max(sw, sh) * 0.45, Math.max(1, Math.min(9, level)));
        ctx.restore();
      }
    } else {
      const tokenR = Math.max(3, Math.min(cellW, cellH) * 0.34);
      const badge = kind
        .split(/[\s_-]+/)
        .filter(Boolean)
        .map((w) => w[0])
        .join('')
        .slice(0, 2)
        .toUpperCase() || kind.slice(0, 2).toUpperCase();
      for (const pt of layout.points) {
        const px = pt.x * sx;
        const py = pt.y * sy;
        ctx.save();
        ctx.translate(px, py);
        ctx.beginPath();
        ctx.arc(0, 0, tokenR, 0, Math.PI * 2);
        ctx.fillStyle = '#232b36';
        ctx.fill();
        ctx.strokeStyle = '#74b9ff';
        ctx.lineWidth = 1.2;
        ctx.stroke();
        ctx.beginPath();
        ctx.arc(0, 0, tokenR * 0.72, 0, Math.PI * 2);
        ctx.fillStyle = '#3d8dff';
        ctx.fill();
        ctx.beginPath();
        ctx.moveTo(0, -tokenR * 0.95);
        ctx.lineTo(tokenR * 0.32, -tokenR * 0.45);
        ctx.lineTo(-tokenR * 0.32, -tokenR * 0.45);
        ctx.closePath();
        ctx.fillStyle = '#e6e9ee';
        ctx.fill();
        if (tokenR >= 7) {
          ctx.fillStyle = '#f4f8ff';
          ctx.font = `700 ${Math.round(tokenR * 0.8)}px system-ui, sans-serif`;
          ctx.textAlign = 'center';
          ctx.textBaseline = 'middle';
          ctx.fillText(badge, 0, 1);
        }
        ctx.restore();
      }
    }

    // 5. Outer tactical grid border
    ctx.strokeStyle = 'rgba(104, 174, 255, 0.65)';
    ctx.lineWidth = 1.25;
    ctx.strokeRect(0.5, 0.5, boxSize.w - 1, boxSize.h - 1);
    ctx.restore();
  }, [boxSize, kind, layout, level]);

  return (
    <div className="hangar-formation-canvas-wrap">
      <canvas
        ref={canvasRef}
        className="hangar-formation-canvas"
        style={{ width: boxSize.w + 6, height: boxSize.h + 6 }}
        aria-label={`${kind} formation ${layout.w}×${layout.d}m, ${members} units`}
      />
    </div>
  );
}
