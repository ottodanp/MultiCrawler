/**
 * Deterministic force-directed layout for the Chart tab.
 *
 * - Initial positions are seeded from a hash of each URL so reloads are stable.
 * - Spring forces pull linked pages together; Barnes-Hut quadtree repulsion
 *   keeps unrelated pages apart in O(n log n) per step (1,000+ nodes).
 * - The simulation is pure data manipulation so tests and reduced-motion
 *   rendering can settle it without a canvas or requestAnimationFrame.
 */

export interface LayoutNode {
  id: string;
  x: number;
  y: number;
  vx: number;
  vy: number;
  fx: number;
  fy: number;
}

export interface LayoutEdge {
  source: string;
  target: string;
}

export interface LayoutState {
  nodes: LayoutNode[];
  nodeById: Map<string, LayoutNode>;
  edges: LayoutEdge[];
  alpha: number;
  ticks: number;
  rootId: string | null;
}

export interface ForceLayoutOptions {
  alphaMin: number;
  alphaDecay: number;
  maxTicks: number;
  velocityDecay: number;
  linkDistance: number;
  linkStrength: number;
  repulsion: number;
  centerStrength: number;
  theta: number;
}

export const DEFAULT_FORCE_OPTIONS: ForceLayoutOptions = {
  alphaMin: 0.02,
  alphaDecay: 0.04,
  maxTicks: 320,
  velocityDecay: 0.58,
  linkDistance: 90,
  linkStrength: 0.045,
  repulsion: 1400,
  centerStrength: 0.012,
  theta: 0.9,
};

const MAX_QUAD_DEPTH = 16;
const MAX_VELOCITY = 45;
const REPULSION_SOFTENING = 36;
const GOLDEN_ANGLE = 2.399963229728653;

/** FNV-1a 32-bit hash. */
export function hashString(value: string): number {
  let hash = 0x811c9dc5;
  for (let index = 0; index < value.length; index += 1) {
    hash ^= value.charCodeAt(index);
    hash = Math.imul(hash, 0x01000193);
  }
  return hash >>> 0;
}

function mulberry32(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let value = state;
    value = Math.imul(value ^ (value >>> 15), value | 1);
    value ^= value + Math.imul(value ^ (value >>> 7), value | 61);
    return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
  };
}

export function seedPositionForUrl(url: string): { x: number; y: number } {
  const random = mulberry32(hashString(url));
  const angle = random() * Math.PI * 2;
  const radius = 70 + Math.sqrt(random()) * 430;
  return {
    x: Math.cos(angle) * radius,
    y: Math.sin(angle) * radius,
  };
}

export function createForceLayout(
  nodes: ReadonlyArray<{ id: string }>,
  edges: ReadonlyArray<LayoutEdge>,
  previous: LayoutState | null = null,
  rootId: string | null = null,
): LayoutState {
  const previousById = previous?.nodeById;
  const nextNodes: LayoutNode[] = nodes.map((node) => {
    const existing = previousById?.get(node.id);
    if (existing) {
      return {
        id: node.id,
        x: existing.x,
        y: existing.y,
        vx: existing.vx,
        vy: existing.vy,
        fx: 0,
        fy: 0,
      };
    }
    const seeded =
      node.id === rootId ? { x: 0, y: 0 } : seedPositionForUrl(node.id);
    return {
      id: node.id,
      x: seeded.x,
      y: seeded.y,
      vx: 0,
      vy: 0,
      fx: 0,
      fy: 0,
    };
  });
  return {
    nodes: nextNodes,
    nodeById: new Map(nextNodes.map((node) => [node.id, node])),
    edges: edges.map((edge) => ({ source: edge.source, target: edge.target })),
    alpha: previous ? 0.65 : 1,
    ticks: 0,
    rootId,
  };
}

export function reheatLayout(state: LayoutState, alpha = 0.5): LayoutState {
  state.alpha = Math.max(state.alpha, alpha);
  // Each reheat gets a fresh tick budget so repeated drags keep animating
  // instead of immediately stopping at a cumulative maxTicks cap.
  state.ticks = 0;
  return state;
}

export function resetLayoutPositions(state: LayoutState): LayoutState {
  for (const node of state.nodes) {
    const seeded =
      node.id === state.rootId
        ? { x: 0, y: 0 }
        : seedPositionForUrl(node.id);
    node.x = seeded.x;
    node.y = seeded.y;
    node.vx = 0;
    node.vy = 0;
    node.fx = 0;
    node.fy = 0;
  }
  state.alpha = 1;
  state.ticks = 0;
  return state;
}

interface Quad {
  cx: number;
  cy: number;
  half: number;
  mass: number;
  mx: number;
  my: number;
  /** -1 = empty/internal, >= 0 = single node index, -2 = coincident aggregate. */
  body: number;
  kids: Quad[] | null;
}

function createQuad(cx: number, cy: number, half: number): Quad {
  return { cx, cy, half, mass: 0, mx: 0, my: 0, body: -1, kids: null };
}

function updateQuadMass(quad: Quad, x: number, y: number): void {
  if (quad.mass === 0) {
    quad.mx = x;
    quad.my = y;
  } else {
    quad.mx = (quad.mx * quad.mass + x) / (quad.mass + 1);
    quad.my = (quad.my * quad.mass + y) / (quad.mass + 1);
  }
  quad.mass += 1;
}

function childIndex(quad: Quad, x: number, y: number): number {
  return (x >= quad.cx ? 1 : 0) + (y >= quad.cy ? 2 : 0);
}

function insertQuad(
  quad: Quad,
  index: number,
  x: number,
  y: number,
  nodes: readonly LayoutNode[],
  depth: number,
): void {
  updateQuadMass(quad, x, y);
  if (quad.kids) {
    insertQuad(quad.kids[childIndex(quad, x, y)], index, x, y, nodes, depth + 1);
    return;
  }
  if (quad.body === -1) {
    quad.body = index;
    return;
  }
  if (quad.body === -2 || depth >= MAX_QUAD_DEPTH || quad.half <= 1e-6) {
    quad.body = -2;
    return;
  }
  const existingIndex = quad.body;
  const existing = nodes[existingIndex];
  const half = quad.half / 2;
  quad.kids = [
    createQuad(quad.cx - half, quad.cy - half, half),
    createQuad(quad.cx + half, quad.cy - half, half),
    createQuad(quad.cx - half, quad.cy + half, half),
    createQuad(quad.cx + half, quad.cy + half, half),
  ];
  quad.body = -1;
  insertQuad(
    quad.kids[childIndex(quad, existing.x, existing.y)],
    existingIndex,
    existing.x,
    existing.y,
    nodes,
    depth + 1,
  );
  insertQuad(
    quad.kids[childIndex(quad, x, y)],
    index,
    x,
    y,
    nodes,
    depth + 1,
  );
}

function applyRepulsion(
  quad: Quad,
  node: LayoutNode,
  nodeIndex: number,
  repulsion: number,
  thetaSquared: number,
): void {
  if (quad.mass === 0) {
    return;
  }
  if (quad.kids) {
    const dx = quad.mx - node.x;
    const dy = quad.my - node.y;
    const distSquared = dx * dx + dy * dy;
    const width = quad.half * 2;
    if (distSquared > 1e-12 && width * width < thetaSquared * distSquared) {
      addRepulsionForce(node, nodeIndex, dx, dy, quad.mass, repulsion);
      return;
    }
    for (const kid of quad.kids) {
      applyRepulsion(kid, node, nodeIndex, repulsion, thetaSquared);
    }
    return;
  }
  if (quad.body === -1) {
    return;
  }
  if (quad.body >= 0 && quad.body === nodeIndex) {
    return;
  }
  const dx = quad.mx - node.x;
  const dy = quad.my - node.y;
  const mass = quad.body === -2 ? quad.mass : 1;
  addRepulsionForce(node, nodeIndex, dx, dy, mass, repulsion);
}

function addRepulsionForce(
  node: LayoutNode,
  nodeIndex: number,
  dx: number,
  dy: number,
  mass: number,
  repulsion: number,
): void {
  const distSquared = dx * dx + dy * dy;
  if (distSquared < 1e-6) {
    // Coincident nodes: push apart deterministically instead of dividing by 0.
    const angle = (nodeIndex + 1) * GOLDEN_ANGLE;
    const push = 0.4 * Math.min(mass, 4);
    node.fx += Math.cos(angle) * push;
    node.fy += Math.sin(angle) * push;
    return;
  }
  const dist = Math.sqrt(distSquared);
  const force = (repulsion * mass) / (distSquared + REPULSION_SOFTENING);
  node.fx -= (dx / dist) * force;
  node.fy -= (dy / dist) * force;
}

function buildQuadTree(activeNodes: readonly LayoutNode[]): Quad | null {
  if (activeNodes.length === 0) {
    return null;
  }
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const node of activeNodes) {
    if (node.x < minX) minX = node.x;
    if (node.y < minY) minY = node.y;
    if (node.x > maxX) maxX = node.x;
    if (node.y > maxY) maxY = node.y;
  }
  const span = Math.max(maxX - minX, maxY - minY, 1e-3);
  const half = span / 2 + 1e-3;
  const root = createQuad((minX + maxX) / 2, (minY + maxY) / 2, half);
  for (let index = 0; index < activeNodes.length; index += 1) {
    const node = activeNodes[index];
    insertQuad(root, index, node.x, node.y, activeNodes, 0);
  }
  return root;
}

function integrate(
  state: LayoutState,
  activeIds: ReadonlySet<string> | null,
  options: ForceLayoutOptions,
  pinnedIds: ReadonlySet<string> | null = null,
) {
  const activeNodes: LayoutNode[] = [];
  for (const node of state.nodes) {
    if (!activeIds || activeIds.has(node.id)) {
      node.fx = 0;
      node.fy = 0;
      activeNodes.push(node);
    } else {
      node.vx = 0;
      node.vy = 0;
    }
  }

  if (activeNodes.length > 0) {
    const root = buildQuadTree(activeNodes);
    if (root) {
      const thetaSquared = options.theta * options.theta;
      for (let index = 0; index < activeNodes.length; index += 1) {
        applyRepulsion(
          root,
          activeNodes[index],
          index,
          options.repulsion,
          thetaSquared,
        );
      }
    }

    for (const edge of state.edges) {
      if (edge.source === edge.target) {
        continue;
      }
      const source = state.nodeById.get(edge.source);
      const target = state.nodeById.get(edge.target);
      if (!source || !target) {
        continue;
      }
      if (
        activeIds &&
        (!activeIds.has(source.id) || !activeIds.has(target.id))
      ) {
        continue;
      }
      const dx = target.x - source.x;
      const dy = target.y - source.y;
      const distSquared = dx * dx + dy * dy;
      if (distSquared < 1e-8) {
        continue;
      }
      const dist = Math.sqrt(distSquared);
      const force = (dist - options.linkDistance) * options.linkStrength;
      const fx = (dx / dist) * force;
      const fy = (dy / dist) * force;
      source.fx += fx;
      source.fy += fy;
      target.fx -= fx;
      target.fy -= fy;
    }

    const alpha = state.alpha;
    for (const node of activeNodes) {
      if (pinnedIds && pinnedIds.has(node.id)) {
        // Dragged nodes stay under the pointer while still pushing neighbors.
        node.vx = 0;
        node.vy = 0;
        continue;
      }
      node.fx -= node.x * options.centerStrength;
      node.fy -= node.y * options.centerStrength;
      let vx = (node.vx + node.fx * alpha) * options.velocityDecay;
      let vy = (node.vy + node.fy * alpha) * options.velocityDecay;
      if (vx > MAX_VELOCITY) vx = MAX_VELOCITY;
      if (vx < -MAX_VELOCITY) vx = -MAX_VELOCITY;
      if (vy > MAX_VELOCITY) vy = MAX_VELOCITY;
      if (vy < -MAX_VELOCITY) vy = -MAX_VELOCITY;
      if (!Number.isFinite(vx)) vx = 0;
      if (!Number.isFinite(vy)) vy = 0;
      node.vx = vx;
      node.vy = vy;
      node.x += vx;
      node.y += vy;
      if (!Number.isFinite(node.x)) node.x = 0;
      if (!Number.isFinite(node.y)) node.y = 0;
    }
  }

  state.alpha *= 1 - options.alphaDecay;
  state.ticks += 1;
}

/**
 * Advances the simulation by one tick. Returns true while the layout is still
 * cooling and should schedule another animation frame.
 */
export function stepForceLayout(
  state: LayoutState,
  activeIds: ReadonlySet<string> | null = null,
  options: ForceLayoutOptions = DEFAULT_FORCE_OPTIONS,
  pinnedIds: ReadonlySet<string> | null = null,
): boolean {
  integrate(state, activeIds, options, pinnedIds);
  return state.alpha > options.alphaMin && state.ticks < options.maxTicks;
}

/** Runs a bounded synchronous settle (used for prefers-reduced-motion and tests). */
export function settleForceLayout(
  state: LayoutState,
  activeIds: ReadonlySet<string> | null = null,
  iterations = 60,
  options: ForceLayoutOptions = DEFAULT_FORCE_OPTIONS,
): LayoutState {
  for (let index = 0; index < iterations; index += 1) {
    integrate(state, activeIds, options);
  }
  state.alpha = Math.min(state.alpha, options.alphaMin);
  return state;
}

export interface LayoutBounds {
  minX: number;
  minY: number;
  maxX: number;
  maxY: number;
}

export function computeLayoutBounds(
  state: LayoutState,
  nodeIds?: ReadonlySet<string> | null,
): LayoutBounds | null {
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  let found = false;
  for (const node of state.nodes) {
    if (nodeIds && !nodeIds.has(node.id)) {
      continue;
    }
    found = true;
    if (node.x < minX) minX = node.x;
    if (node.y < minY) minY = node.y;
    if (node.x > maxX) maxX = node.x;
    if (node.y > maxY) maxY = node.y;
  }
  if (!found) {
    return null;
  }
  return { minX, minY, maxX, maxY };
}
