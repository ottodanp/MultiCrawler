"use client";

import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
} from "react";
import type { ChartGraph, ChartNode } from "./chart-graph";
import { chartHostColor, chartTopologyKey, shortenLabel } from "./chart-graph";
import {
  DEFAULT_FORCE_OPTIONS,
  computeLayoutBounds,
  createForceLayout,
  reheatLayout,
  resetLayoutPositions,
  settleForceLayout,
  stepForceLayout,
  type LayoutState,
} from "./chart-layout";

const MIN_SCALE = 0.06;
const MAX_SCALE = 32;
const REDUCED_MOTION_ITERATIONS = 60;
const FIT_PADDING = 48;
const EDGE_HIT_RADIUS = 6;
const LABEL_FONT = '11px "IBM Plex Sans", system-ui, sans-serif';
const LABEL_FONT_EMPHASIS = '600 12px "IBM Plex Sans", system-ui, sans-serif';

export interface ChartFocusRequest {
  nodeId: string;
  nonce: number;
}

export interface GraphCanvasProps {
  /** Full graph used for stable simulation state (hidden hosts keep positions). */
  graph: ChartGraph;
  /** Host-filtered graph actually drawn and interactive. */
  visibleGraph: ChartGraph;
  selectedNodeId: string | null;
  selectedEdgeId: string | null;
  matchedNodeIds: ReadonlySet<string> | null;
  matchedEdgeIds: ReadonlySet<string> | null;
  focusRequest: ChartFocusRequest | null;
  onSelectNode: (nodeId: string) => void;
  onSelectEdge: (edgeId: string) => void;
  onClearSelection: () => void;
}

interface ScreenNode {
  x: number;
  y: number;
  r: number;
  node: ChartNode;
}

interface ViewTransform {
  scale: number;
  tx: number;
  ty: number;
}

interface PointerState {
  pointerId: number;
  mode: "pan" | "node";
  startX: number;
  startY: number;
  lastX: number;
  lastY: number;
  moved: boolean;
  nodeId: string | null;
  grabOffsetX: number;
  grabOffsetY: number;
}

function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value));
}

function requestFrame(callback: FrameRequestCallback): number {
  if (typeof window !== "undefined" && typeof window.requestAnimationFrame === "function") {
    return window.requestAnimationFrame(callback);
  }
  return window.setTimeout(
    () => callback(typeof performance !== "undefined" ? performance.now() : Date.now()),
    16,
  );
}

function cancelFrame(handle: number): void {
  if (typeof window === "undefined") {
    return;
  }
  if (typeof window.cancelAnimationFrame === "function") {
    window.cancelAnimationFrame(handle);
  } else {
    window.clearTimeout(handle);
  }
}

function nodeScreenRadius(node: ChartNode, emphasized: boolean): number {
  const base = 4 + Math.min(6, Math.sqrt(Math.max(0, node.degree)) * 1.5);
  return base + (node.isRoot ? 2 : 0) + (emphasized ? 1.5 : 0);
}

function addEdgePath(
  ctx: CanvasRenderingContext2D,
  source: ScreenNode,
  target: ScreenNode,
): void {
  if (source.node.id === target.node.id) {
    const radius = source.r * 1.7;
    ctx.moveTo(source.x + radius, source.y);
    ctx.arc(source.x, source.y, radius, 0, Math.PI * 2);
    return;
  }
  ctx.moveTo(source.x, source.y);
  ctx.lineTo(target.x, target.y);
}

function addArrowHead(
  ctx: CanvasRenderingContext2D,
  source: ScreenNode,
  target: ScreenNode,
): void {
  if (source.node.id === target.node.id) {
    return;
  }
  const dx = target.x - source.x;
  const dy = target.y - source.y;
  const dist = Math.hypot(dx, dy);
  if (dist < target.r + 8) {
    return;
  }
  const ux = dx / dist;
  const uy = dy / dist;
  const tipX = target.x - ux * (target.r + 2);
  const tipY = target.y - uy * (target.r + 2);
  const baseX = tipX - ux * 7;
  const baseY = tipY - uy * 7;
  const perpX = -uy * 3.2;
  const perpY = ux * 3.2;
  ctx.moveTo(tipX, tipY);
  ctx.lineTo(baseX + perpX, baseY + perpY);
  ctx.lineTo(baseX - perpX, baseY - perpY);
  ctx.closePath();
}

function incidentEdges(
  visible: ChartGraph,
  nodeId: string,
): { nodeIds: Set<string>; edgeIds: Set<string> } {
  const nodeIds = new Set<string>([nodeId]);
  const edgeIds = new Set<string>();
  for (const edge of visible.edges) {
    if (edge.source === nodeId || edge.target === nodeId) {
      edgeIds.add(edge.id);
      nodeIds.add(edge.source);
      nodeIds.add(edge.target);
    }
  }
  return { nodeIds, edgeIds };
}

export function GraphCanvas({
  graph,
  visibleGraph,
  selectedNodeId,
  selectedEdgeId,
  matchedNodeIds,
  matchedEdgeIds,
  focusRequest,
  onSelectNode,
  onSelectEdge,
  onClearSelection,
}: GraphCanvasProps) {
  const wrapperRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);

  const graphRef = useRef(graph);
  const visibleGraphRef = useRef(visibleGraph);
  const selectedNodeIdRef = useRef(selectedNodeId);
  const selectedEdgeIdRef = useRef(selectedEdgeId);
  const matchedNodeIdsRef = useRef(matchedNodeIds);
  const matchedEdgeIdsRef = useRef(matchedEdgeIds);
  const topologyKey = useMemo(() => chartTopologyKey(graph), [graph]);

  const layoutRef = useRef<LayoutState | null>(null);
  const activeIdsRef = useRef<ReadonlySet<string> | null>(null);
  const viewRef = useRef<ViewTransform>({ scale: 1, tx: 0, ty: 0 });
  const sizeRef = useRef({ width: 0, height: 0, dpr: 1 });
  const autoFitRef = useRef(true);
  const reducedMotionRef = useRef(false);
  const labelColorRef = useRef("#dbe7f3");
  const hoverNodeIdRef = useRef<string | null>(null);
  const hoverEdgeIdRef = useRef<string | null>(null);
  const pinnedNodeIdRef = useRef<string | null>(null);
  const pointerStateRef = useRef<PointerState | null>(null);
  const mountedRef = useRef(true);
  const runningRef = useRef(false);
  const rafRef = useRef<number | null>(null);
  const drawRafRef = useRef<number | null>(null);
  const viewAnimRafRef = useRef<number | null>(null);

  const draw = useCallback(() => {
    const canvas = canvasRef.current;
    if (!canvas) {
      return;
    }
    const ctx = canvas.getContext("2d");
    if (!ctx) {
      return;
    }
    const { width, height, dpr } = sizeRef.current;
    if (width <= 0 || height <= 0) {
      return;
    }
    const layout = layoutRef.current;
    if (!layout) {
      return;
    }
    const visible = visibleGraphRef.current;
    const view = viewRef.current;
    const selectedNode = selectedNodeIdRef.current;
    const selectedEdge = selectedEdgeIdRef.current;
    const hoverNode = hoverNodeIdRef.current;
    const hoverEdge = hoverEdgeIdRef.current;
    const matchedNodes = matchedNodeIdsRef.current;
    const matchedEdges = matchedEdgeIdsRef.current;
    const searchActive = matchedNodes !== null;

    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, width, height);
    ctx.lineCap = "round";
    ctx.lineJoin = "round";

    const positions = new Map<string, ScreenNode>();
    for (const node of visible.nodes) {
      const layoutNode = layout.nodeById.get(node.id);
      if (!layoutNode) {
        continue;
      }
      const emphasized = node.id === selectedNode || node.id === hoverNode;
      positions.set(node.id, {
        x: layoutNode.x * view.scale + view.tx,
        y: layoutNode.y * view.scale + view.ty,
        r: nodeScreenRadius(node, emphasized),
        node,
      });
    }

    let focusNodeIds: Set<string> | null = null;
    let focusEdgeIds: Set<string> | null = null;
    let focusSource: "hover" | "selection" | "search" | null = null;
    if (hoverNode !== null && positions.has(hoverNode)) {
      const incident = incidentEdges(visible, hoverNode);
      focusNodeIds = incident.nodeIds;
      focusEdgeIds = incident.edgeIds;
      focusSource = "hover";
    } else if (hoverEdge !== null) {
      const edge = visible.edgeById.get(hoverEdge);
      if (edge) {
        focusNodeIds = new Set([edge.source, edge.target]);
        focusEdgeIds = new Set([edge.id]);
        focusSource = "hover";
      }
    } else if (selectedNode !== null && positions.has(selectedNode)) {
      const incident = incidentEdges(visible, selectedNode);
      focusNodeIds = incident.nodeIds;
      focusEdgeIds = incident.edgeIds;
      focusSource = "selection";
    } else if (selectedEdge !== null) {
      const edge = visible.edgeById.get(selectedEdge);
      if (edge) {
        focusNodeIds = new Set([edge.source, edge.target]);
        focusEdgeIds = new Set([edge.id]);
        focusSource = "selection";
      }
    } else if (searchActive) {
      focusNodeIds = new Set(matchedNodes);
      focusEdgeIds = new Set(matchedEdges ?? []);
      focusSource = "search";
    }

    // Base edges in one batched path for performance on dense graphs.
    const drawBaseArrows = visible.edges.length <= 300 && view.scale >= 0.45;
    ctx.strokeStyle = "#8b9bb0";
    ctx.fillStyle = "#8b9bb0";
    ctx.lineWidth = 1;
    ctx.globalAlpha =
      focusEdgeIds === null ? 0.55 : focusSource === "search" ? 0.16 : 0.12;
    ctx.beginPath();
    for (const edge of visible.edges) {
      if (focusEdgeIds?.has(edge.id)) {
        continue;
      }
      const source = positions.get(edge.source);
      const target = positions.get(edge.target);
      if (!source || !target) {
        continue;
      }
      addEdgePath(ctx, source, target);
    }
    ctx.stroke();
    if (drawBaseArrows) {
      ctx.beginPath();
      for (const edge of visible.edges) {
        if (focusEdgeIds?.has(edge.id)) {
          continue;
        }
        const source = positions.get(edge.source);
        const target = positions.get(edge.target);
        if (!source || !target) {
          continue;
        }
        addArrowHead(ctx, source, target);
      }
      ctx.fill();
    }

    // Highlighted edges drawn individually with host colors and arrowheads.
    if (focusEdgeIds && focusEdgeIds.size > 0) {
      for (const edge of visible.edges) {
        if (!focusEdgeIds.has(edge.id)) {
          continue;
        }
        const source = positions.get(edge.source);
        const target = positions.get(edge.target);
        if (!source || !target) {
          continue;
        }
        const color = chartHostColor(visible, source.node.host);
        const isDirect = edge.id === selectedEdge || edge.id === hoverEdge;
        ctx.globalAlpha = 0.95;
        ctx.strokeStyle = color;
        ctx.fillStyle = color;
        ctx.lineWidth = isDirect ? 2.4 : 1.7;
        ctx.beginPath();
        addEdgePath(ctx, source, target);
        ctx.stroke();
        ctx.beginPath();
        addArrowHead(ctx, source, target);
        ctx.fill();
      }
    }

    const selectedEdgeValue =
      selectedEdge !== null ? visible.edgeById.get(selectedEdge) : undefined;

    // Nodes.
    for (const [id, position] of positions) {
      const { node } = position;
      const inFocus = focusNodeIds === null || focusNodeIds.has(id);
      const alpha = inFocus ? 1 : 0.16;
      const color = chartHostColor(visible, node.host);

      ctx.globalAlpha = alpha;
      ctx.fillStyle = color;
      ctx.beginPath();
      ctx.arc(position.x, position.y, position.r, 0, Math.PI * 2);
      ctx.fill();

      if (node.isRoot) {
        ctx.globalAlpha = alpha * 0.9;
        ctx.strokeStyle = "#f8fafc";
        ctx.lineWidth = 2;
        ctx.beginPath();
        ctx.arc(position.x, position.y, position.r + 3.5, 0, Math.PI * 2);
        ctx.stroke();
      }

      if (id === selectedNode) {
        ctx.globalAlpha = 1;
        ctx.strokeStyle = "#f8fafc";
        ctx.lineWidth = 2.4;
        ctx.beginPath();
        ctx.arc(position.x, position.y, position.r + 6, 0, Math.PI * 2);
        ctx.stroke();
      } else if (id === hoverNode) {
        ctx.globalAlpha = 1;
        ctx.strokeStyle = "rgba(248,250,252,0.75)";
        ctx.lineWidth = 1.6;
        ctx.beginPath();
        ctx.arc(position.x, position.y, position.r + 5.5, 0, Math.PI * 2);
        ctx.stroke();
      } else if (
        selectedEdgeValue &&
        focusSource === "selection" &&
        (selectedEdgeValue.source === id || selectedEdgeValue.target === id)
      ) {
        ctx.globalAlpha = 1;
        ctx.strokeStyle = "#f8fafc";
        ctx.lineWidth = 2;
        ctx.beginPath();
        ctx.arc(position.x, position.y, position.r + 5, 0, Math.PI * 2);
        ctx.stroke();
      } else if (
        focusSource === "search" &&
        matchedNodes?.has(id) &&
        !node.isRoot
      ) {
        ctx.globalAlpha = 1;
        ctx.strokeStyle = "rgba(248,250,252,0.85)";
        ctx.lineWidth = 1.4;
        ctx.beginPath();
        ctx.arc(position.x, position.y, position.r + 4.5, 0, Math.PI * 2);
        ctx.stroke();
      }
    }

    // Labels with level-of-detail cap and truncation.
    const maxLabels =
      view.scale < 0.5 ? 16 : visible.nodes.length > 400 ? 36 : 70;
    const candidates: Array<{ id: string; score: number }> = [];
    for (const [id, position] of positions) {
      if (focusNodeIds !== null && !focusNodeIds.has(id)) {
        continue;
      }
      if (
        position.x < -120 ||
        position.x > width + 120 ||
        position.y < -60 ||
        position.y > height + 60
      ) {
        continue;
      }
      let score = position.node.degree * 0.5 + (position.node.isRoot ? 50 : 0);
      if (id === selectedNode) score += 1000;
      if (id === hoverNode) score += 900;
      if (matchedNodes?.has(id)) score += 500;
      candidates.push({ id, score });
    }
    candidates.sort((left, right) =>
      right.score !== left.score
        ? right.score - left.score
        : left.id < right.id
          ? -1
          : left.id > right.id
            ? 1
            : 0,
    );
    ctx.textAlign = "center";
    ctx.textBaseline = "top";
    ctx.fillStyle = labelColorRef.current;
    const maxChars = view.scale < 0.7 ? 22 : 30;
    for (const candidate of candidates.slice(0, maxLabels)) {
      const position = positions.get(candidate.id);
      if (!position) {
        continue;
      }
      ctx.globalAlpha = 0.92;
      ctx.font =
        candidate.id === selectedNode || candidate.id === hoverNode
          ? LABEL_FONT_EMPHASIS
          : LABEL_FONT;
      ctx.fillText(
        shortenLabel(position.node.label, maxChars),
        position.x,
        position.y + position.r + 5,
      );
    }
    ctx.globalAlpha = 1;
  }, []);

  const scheduleDraw = useCallback(() => {
    if (!mountedRef.current || drawRafRef.current !== null) {
      return;
    }
    drawRafRef.current = requestFrame(() => {
      drawRafRef.current = null;
      if (mountedRef.current) {
        draw();
      }
    });
  }, [draw]);

  const refreshLabelColor = useCallback(() => {
    const wrapper = wrapperRef.current;
    if (
      !wrapper ||
      typeof window === "undefined" ||
      typeof window.getComputedStyle !== "function"
    ) {
      return;
    }
    const color = window.getComputedStyle(wrapper).color;
    if (color && color !== labelColorRef.current) {
      labelColorRef.current = color;
      scheduleDraw();
    }
  }, [scheduleDraw]);

  const cancelViewAnimation = useCallback(() => {
    if (viewAnimRafRef.current !== null) {
      cancelFrame(viewAnimRafRef.current);
      viewAnimRafRef.current = null;
    }
  }, []);

  const computeFitView = useCallback((): ViewTransform | null => {
    const layout = layoutRef.current;
    if (!layout) {
      return null;
    }
    const visible = visibleGraphRef.current;
    if (visible.nodes.length === 0) {
      return null;
    }
    const bounds = computeLayoutBounds(
      layout,
      new Set(visible.nodes.map((node) => node.id)),
    );
    if (!bounds) {
      return null;
    }
    const { width, height } = sizeRef.current;
    if (width <= 0 || height <= 0) {
      return { scale: 1, tx: 0, ty: 0 };
    }
    const availableWidth = Math.max(1, width - FIT_PADDING * 2);
    const availableHeight = Math.max(1, height - FIT_PADDING * 2);
    const boundsWidth = bounds.maxX - bounds.minX;
    const boundsHeight = bounds.maxY - bounds.minY;
    const scaleX = boundsWidth > 1e-3 ? availableWidth / boundsWidth : 1.2;
    const scaleY = boundsHeight > 1e-3 ? availableHeight / boundsHeight : 1.2;
    const scale = clamp(Math.min(scaleX, scaleY), MIN_SCALE, 2.2);
    const centerX = (bounds.minX + bounds.maxX) / 2;
    const centerY = (bounds.minY + bounds.maxY) / 2;
    return {
      scale,
      tx: width / 2 - centerX * scale,
      ty: height / 2 - centerY * scale,
    };
  }, []);

  const fitViewNow = useCallback(() => {
    const target = computeFitView();
    if (target) {
      viewRef.current = target;
    }
  }, [computeFitView]);

  const animateViewTo = useCallback(
    (target: ViewTransform, duration = 180) => {
      cancelViewAnimation();
      if (reducedMotionRef.current || duration <= 0) {
        viewRef.current = target;
        scheduleDraw();
        return;
      }
      const from = { ...viewRef.current };
      const start =
        typeof performance !== "undefined" ? performance.now() : Date.now();
      const step = () => {
        if (!mountedRef.current) {
          viewAnimRafRef.current = null;
          return;
        }
        const now =
          typeof performance !== "undefined" ? performance.now() : Date.now();
        const t = clamp((now - start) / duration, 0, 1);
        const ease = 1 - Math.pow(1 - t, 3);
        viewRef.current = {
          scale: from.scale + (target.scale - from.scale) * ease,
          tx: from.tx + (target.tx - from.tx) * ease,
          ty: from.ty + (target.ty - from.ty) * ease,
        };
        draw();
        if (t < 1) {
          viewAnimRafRef.current = requestFrame(step);
        } else {
          viewAnimRafRef.current = null;
        }
      };
      viewAnimRafRef.current = requestFrame(step);
    },
    [cancelViewAnimation, draw, scheduleDraw],
  );

  const startSimulation = useCallback(() => {
    if (runningRef.current) {
      return;
    }
    runningRef.current = true;
    const tick = () => {
      rafRef.current = null;
      if (!mountedRef.current) {
        runningRef.current = false;
        return;
      }
      const layout = layoutRef.current;
      if (!layout) {
        runningRef.current = false;
        return;
      }
      const pinnedId = pinnedNodeIdRef.current;
      const pinned = pinnedId ? new Set([pinnedId]) : null;
      const still = stepForceLayout(
        layout,
        activeIdsRef.current,
        DEFAULT_FORCE_OPTIONS,
        pinned,
      );
      if (still && !reducedMotionRef.current) {
        draw();
        rafRef.current = requestFrame(tick);
      } else {
        runningRef.current = false;
        if (autoFitRef.current) {
          fitViewNow();
          autoFitRef.current = false;
        }
        draw();
      }
    };
    rafRef.current = requestFrame(tick);
  }, [draw, fitViewNow]);

  const zoomAt = useCallback(
    (screenX: number, screenY: number, factor: number) => {
      cancelViewAnimation();
      const view = viewRef.current;
      const nextScale = clamp(view.scale * factor, MIN_SCALE, MAX_SCALE);
      if (Math.abs(nextScale - view.scale) < 1e-5) {
        return;
      }
      const worldX = (screenX - view.tx) / view.scale;
      const worldY = (screenY - view.ty) / view.scale;
      viewRef.current = {
        scale: nextScale,
        tx: screenX - worldX * nextScale,
        ty: screenY - worldY * nextScale,
      };
      autoFitRef.current = false;
      scheduleDraw();
    },
    [cancelViewAnimation, scheduleDraw],
  );

  const zoomBy = useCallback(
    (factor: number) => {
      const { width, height } = sizeRef.current;
      zoomAt(width / 2, height / 2, factor);
    },
    [zoomAt],
  );

  const fitViewAnimated = useCallback(() => {
    autoFitRef.current = false;
    const target = computeFitView();
    if (!target) {
      return;
    }
    animateViewTo(target, 200);
  }, [animateViewTo, computeFitView]);

  const resetLayout = useCallback(() => {
    const layout = layoutRef.current;
    if (!layout) {
      return;
    }
    cancelViewAnimation();
    resetLayoutPositions(layout);
    const visible = visibleGraphRef.current;
    activeIdsRef.current = new Set(visible.nodes.map((node) => node.id));
    autoFitRef.current = true;
    if (reducedMotionRef.current) {
      settleForceLayout(
        layout,
        activeIdsRef.current,
        REDUCED_MOTION_ITERATIONS,
      );
      fitViewNow();
      autoFitRef.current = false;
      scheduleDraw();
    } else {
      fitViewNow();
      startSimulation();
    }
  }, [
    cancelViewAnimation,
    fitViewNow,
    scheduleDraw,
    startSimulation,
  ]);

  const panBy = useCallback(
    (dx: number, dy: number) => {
      cancelViewAnimation();
      const view = viewRef.current;
      view.tx += dx;
      view.ty += dy;
      autoFitRef.current = false;
      scheduleDraw();
    },
    [cancelViewAnimation, scheduleDraw],
  );

  const endPointerInteraction = useCallback(
    (options: { clearHover?: boolean; reheatIfMoved?: boolean } = {}) => {
      const state = pointerStateRef.current;
      pointerStateRef.current = null;
      pinnedNodeIdRef.current = null;
      if (options.clearHover) {
        hoverNodeIdRef.current = null;
        hoverEdgeIdRef.current = null;
      }
      if (canvasRef.current) {
        canvasRef.current.style.cursor = "grab";
      }
      const wasDrag =
        options.reheatIfMoved === true &&
        state?.mode === "node" &&
        state.moved;
      if (wasDrag) {
        const layout = layoutRef.current;
        if (layout && !reducedMotionRef.current) {
          reheatLayout(layout, 0.35);
          startSimulation();
          return;
        }
      }
      scheduleDraw();
    },
    [scheduleDraw, startSimulation],
  );

  // Reduced-motion preference.
  useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return;
    }
    const query = window.matchMedia("(prefers-reduced-motion: reduce)");
    const apply = () => {
      reducedMotionRef.current = query.matches;
    };
    apply();
    if (typeof query.addEventListener === "function") {
      query.addEventListener("change", apply);
      return () => query.removeEventListener("change", apply);
    }
    query.addListener?.(apply);
    return () => query.removeListener?.(apply);
  }, []);

  // Unmount cleanup.
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (rafRef.current !== null) {
        cancelFrame(rafRef.current);
        rafRef.current = null;
      }
      if (drawRafRef.current !== null) {
        cancelFrame(drawRafRef.current);
        drawRafRef.current = null;
      }
      if (viewAnimRafRef.current !== null) {
        cancelFrame(viewAnimRafRef.current);
        viewAnimRafRef.current = null;
      }
      runningRef.current = false;
    };
  }, []);

  // Canvas size / devicePixelRatio measurement.
  useEffect(() => {
    const wrapper = wrapperRef.current;
    const canvas = canvasRef.current;
    if (!wrapper || !canvas) {
      return;
    }
    const measure = () => {
      const rect = wrapper.getBoundingClientRect();
      const width = Math.max(
        0,
        Math.round(rect.width || wrapper.clientWidth || 0),
      );
      const height = Math.max(
        0,
        Math.round(rect.height || wrapper.clientHeight || 0),
      );
      const dpr =
        typeof window !== "undefined" &&
        typeof window.devicePixelRatio === "number" &&
        window.devicePixelRatio > 0
          ? Math.min(window.devicePixelRatio, 3)
          : 1;
      const previous = sizeRef.current;
      if (
        previous.width === width &&
        previous.height === height &&
        previous.dpr === dpr
      ) {
        return;
      }
      sizeRef.current = { width, height, dpr };
      refreshLabelColor();
      if (width > 0 && height > 0) {
        canvas.width = Math.max(1, Math.round(width * dpr));
        canvas.height = Math.max(1, Math.round(height * dpr));
        if (autoFitRef.current) {
          fitViewNow();
        }
        scheduleDraw();
      }
    };
    measure();
    let observer: ResizeObserver | null = null;
    if (typeof ResizeObserver !== "undefined") {
      observer = new ResizeObserver(measure);
      observer.observe(wrapper);
    }
    if (typeof window !== "undefined") {
      window.addEventListener("resize", measure);
    }
    return () => {
      observer?.disconnect();
      if (typeof window !== "undefined") {
        window.removeEventListener("resize", measure);
      }
    };
  }, [fitViewNow, refreshLabelColor, scheduleDraw]);

  // Re-read label color when the theme attributes change.
  useEffect(() => {
    refreshLabelColor();
    if (typeof MutationObserver === "undefined" || typeof document === "undefined") {
      return;
    }
    const observer = new MutationObserver(() => {
      refreshLabelColor();
    });
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: [
        "data-theme",
        "data-solid",
        "data-brand",
        "data-neutral",
        "data-density",
        "class",
        "style",
      ],
    });
    return () => observer.disconnect();
  }, [refreshLabelColor]);

  // Sync render props into refs for imperative drawing and redraw on changes.
  // This runs before the topology effect so layout/fit sees the latest graph.
  useEffect(() => {
    graphRef.current = graph;
    visibleGraphRef.current = visibleGraph;
    selectedNodeIdRef.current = selectedNodeId;
    selectedEdgeIdRef.current = selectedEdgeId;
    matchedNodeIdsRef.current = matchedNodeIds;
    matchedEdgeIdsRef.current = matchedEdgeIds;
    activeIdsRef.current = new Set(visibleGraph.nodes.map((node) => node.id));
    scheduleDraw();
  }, [
    graph,
    matchedEdgeIds,
    matchedNodeIds,
    scheduleDraw,
    selectedEdgeId,
    selectedNodeId,
    visibleGraph,
  ]);

  // Build/reconcile the force layout only when topology actually changes.
  // Identical refetches and host visibility toggles keep positions and view.
  useEffect(() => {
    const currentGraph = graphRef.current;
    const currentVisible = visibleGraphRef.current;
    const previous = layoutRef.current;
    const next = createForceLayout(
      currentGraph.nodes,
      currentGraph.edges,
      previous,
      currentGraph.rootId,
    );
    layoutRef.current = next;
    activeIdsRef.current = new Set(
      currentVisible.nodes.map((node) => node.id),
    );
    hoverNodeIdRef.current = null;
    hoverEdgeIdRef.current = null;
    if (reducedMotionRef.current) {
      settleForceLayout(next, activeIdsRef.current, REDUCED_MOTION_ITERATIONS);
      if (autoFitRef.current) {
        fitViewNow();
        autoFitRef.current = false;
      }
      scheduleDraw();
    } else {
      if (autoFitRef.current) {
        fitViewNow();
      }
      startSimulation();
    }
  }, [fitViewNow, scheduleDraw, startSimulation, topologyKey]);

  // Window-level pointer fallbacks for failed/lost pointer capture.
  useEffect(() => {
    if (typeof window === "undefined") {
      return;
    }
    const handleWindowPointerUp = () => {
      if (pointerStateRef.current !== null) {
        endPointerInteraction({ clearHover: true, reheatIfMoved: true });
      }
    };
    const handleWindowBlur = () => {
      endPointerInteraction({ clearHover: true, reheatIfMoved: false });
    };
    window.addEventListener("pointerup", handleWindowPointerUp);
    window.addEventListener("blur", handleWindowBlur);
    return () => {
      window.removeEventListener("pointerup", handleWindowPointerUp);
      window.removeEventListener("blur", handleWindowBlur);
    };
  }, [endPointerInteraction]);

  // Center/focus a node requested from search, details, or the accessible list.
  useEffect(() => {
    if (!focusRequest) {
      return;
    }
    const layout = layoutRef.current;
    const node = layout?.nodeById.get(focusRequest.nodeId);
    if (!layout || !node) {
      return;
    }
    const { width, height } = sizeRef.current;
    if (width <= 0 || height <= 0) {
      return;
    }
    const current = viewRef.current;
    const targetScale = clamp(Math.max(current.scale, 0.95), MIN_SCALE, MAX_SCALE);
    autoFitRef.current = false;
    animateViewTo({
      scale: targetScale,
      tx: width / 2 - node.x * targetScale,
      ty: height / 2 - node.y * targetScale,
    });
  }, [animateViewTo, focusRequest]);

  // Wheel zoom needs a non-passive listener so the page does not scroll.
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) {
      return;
    }
    const handleWheel = (event: WheelEvent) => {
      event.preventDefault();
      const rect = canvas.getBoundingClientRect();
      const screenX = event.clientX - rect.left;
      const screenY = event.clientY - rect.top;
      const delta = event.deltaMode === 1 ? event.deltaY * 16 : event.deltaY;
      const factor = Math.exp(-delta * 0.0015);
      zoomAt(screenX, screenY, factor);
    };
    canvas.addEventListener("wheel", handleWheel, { passive: false });
    return () => canvas.removeEventListener("wheel", handleWheel);
  }, [zoomAt]);

  function eventPoint(event: ReactPointerEvent<HTMLCanvasElement>): {
    x: number;
    y: number;
  } {
    const rect = event.currentTarget.getBoundingClientRect();
    return {
      x: event.clientX - rect.left,
      y: event.clientY - rect.top,
    };
  }

  function findNodeAt(screenX: number, screenY: number): string | null {
    const layout = layoutRef.current;
    if (!layout) {
      return null;
    }
    const visible = visibleGraphRef.current;
    const view = viewRef.current;
    let bestId: string | null = null;
    let bestDistance = Infinity;
    for (const node of visible.nodes) {
      const layoutNode = layout.nodeById.get(node.id);
      if (!layoutNode) {
        continue;
      }
      const x = layoutNode.x * view.scale + view.tx;
      const y = layoutNode.y * view.scale + view.ty;
      const emphasized =
        node.id === selectedNodeIdRef.current || node.id === hoverNodeIdRef.current;
      const radius = nodeScreenRadius(node, emphasized) + 4;
      const dx = screenX - x;
      const dy = screenY - y;
      const distance = dx * dx + dy * dy;
      if (distance <= radius * radius && distance < bestDistance) {
        bestDistance = distance;
        bestId = node.id;
      }
    }
    return bestId;
  }

  function findEdgeAt(screenX: number, screenY: number): string | null {
    const layout = layoutRef.current;
    if (!layout) {
      return null;
    }
    const visible = visibleGraphRef.current;
    const view = viewRef.current;
    let bestId: string | null = null;
    let bestDistance = EDGE_HIT_RADIUS * EDGE_HIT_RADIUS;
    for (const edge of visible.edges) {
      if (edge.source === edge.target) {
        continue;
      }
      const sourceNode = layout.nodeById.get(edge.source);
      const targetNode = layout.nodeById.get(edge.target);
      if (!sourceNode || !targetNode) {
        continue;
      }
      const sx = sourceNode.x * view.scale + view.tx;
      const sy = sourceNode.y * view.scale + view.ty;
      const tx = targetNode.x * view.scale + view.tx;
      const ty = targetNode.y * view.scale + view.ty;
      const vx = tx - sx;
      const vy = ty - sy;
      const lengthSquared = vx * vx + vy * vy;
      if (lengthSquared < 1e-6) {
        continue;
      }
      const t = clamp(
        ((screenX - sx) * vx + (screenY - sy) * vy) / lengthSquared,
        0,
        1,
      );
      const projX = sx + vx * t;
      const projY = sy + vy * t;
      const dx = screenX - projX;
      const dy = screenY - projY;
      const distance = dx * dx + dy * dy;
      if (distance <= bestDistance) {
        bestDistance = distance;
        bestId = edge.id;
      }
    }
    return bestId;
  }

  function updateHover(screenX: number, screenY: number) {
    const nextNode = findNodeAt(screenX, screenY);
    const nextEdge = nextNode ? null : findEdgeAt(screenX, screenY);
    if (
      nextNode !== hoverNodeIdRef.current ||
      nextEdge !== hoverEdgeIdRef.current
    ) {
      hoverNodeIdRef.current = nextNode;
      hoverEdgeIdRef.current = nextEdge;
      const canvas = canvasRef.current;
      if (canvas) {
        canvas.style.cursor = nextNode || nextEdge ? "pointer" : "grab";
      }
      scheduleDraw();
    }
  }

  function handlePointerDown(event: ReactPointerEvent<HTMLCanvasElement>) {
    if (event.pointerType === "mouse" && event.button !== 0) {
      return;
    }
    const layout = layoutRef.current;
    if (!layout) {
      return;
    }
    const point = eventPoint(event);
    const view = viewRef.current;
    const nodeId = findNodeAt(point.x, point.y);
    if (nodeId) {
      onSelectNode(nodeId);
      const node = layout.nodeById.get(nodeId);
      const worldX = (point.x - view.tx) / view.scale;
      const worldY = (point.y - view.ty) / view.scale;
      pointerStateRef.current = {
        pointerId: event.pointerId,
        mode: "node",
        startX: point.x,
        startY: point.y,
        lastX: point.x,
        lastY: point.y,
        moved: false,
        nodeId,
        grabOffsetX: node ? node.x - worldX : 0,
        grabOffsetY: node ? node.y - worldY : 0,
      };
      pinnedNodeIdRef.current = nodeId;
      autoFitRef.current = false;
      cancelViewAnimation();
      try {
        event.currentTarget.setPointerCapture?.(event.pointerId);
      } catch {
        // Pointer capture is unavailable in jsdom and some embedded webviews.
      }
      if (canvasRef.current) {
        canvasRef.current.style.cursor = "grabbing";
      }
      event.preventDefault();
      return;
    }
    const edgeId = findEdgeAt(point.x, point.y);
    if (edgeId) {
      onSelectEdge(edgeId);
      pointerStateRef.current = null;
      scheduleDraw();
      return;
    }
    pointerStateRef.current = {
      pointerId: event.pointerId,
      mode: "pan",
      startX: point.x,
      startY: point.y,
      lastX: point.x,
      lastY: point.y,
      moved: false,
      nodeId: null,
      grabOffsetX: 0,
      grabOffsetY: 0,
    };
    cancelViewAnimation();
    try {
      event.currentTarget.setPointerCapture?.(event.pointerId);
    } catch {
      // See above.
    }
    if (canvasRef.current) {
      canvasRef.current.style.cursor = "grabbing";
    }
    event.preventDefault();
  }

  function handlePointerMove(event: ReactPointerEvent<HTMLCanvasElement>) {
    const point = eventPoint(event);
    const state = pointerStateRef.current;
    if (state && state.pointerId === event.pointerId) {
      if (state.mode === "pan") {
        const dx = point.x - state.lastX;
        const dy = point.y - state.lastY;
        if (
          Math.abs(point.x - state.startX) > 2 ||
          Math.abs(point.y - state.startY) > 2
        ) {
          state.moved = true;
        }
        if (dx !== 0 || dy !== 0) {
          const view = viewRef.current;
          view.tx += dx;
          view.ty += dy;
          autoFitRef.current = false;
          state.lastX = point.x;
          state.lastY = point.y;
          scheduleDraw();
        }
      } else if (state.mode === "node" && state.nodeId) {
        const layout = layoutRef.current;
        const node = layout?.nodeById.get(state.nodeId);
        if (node) {
          if (
            Math.abs(point.x - state.startX) > 3 ||
            Math.abs(point.y - state.startY) > 3
          ) {
            state.moved = true;
          }
          const view = viewRef.current;
          const worldX = (point.x - view.tx) / view.scale;
          const worldY = (point.y - view.ty) / view.scale;
          node.x = worldX + state.grabOffsetX;
          node.y = worldY + state.grabOffsetY;
          node.vx = 0;
          node.vy = 0;
          node.fx = 0;
          node.fy = 0;
          state.lastX = point.x;
          state.lastY = point.y;
          scheduleDraw();
        }
      }
      return;
    }
    updateHover(point.x, point.y);
  }

  function handlePointerUp(event: ReactPointerEvent<HTMLCanvasElement>) {
    const state = pointerStateRef.current;
    if (!state || state.pointerId !== event.pointerId) {
      return;
    }
    try {
      event.currentTarget.releasePointerCapture?.(event.pointerId);
    } catch {
      // See above.
    }
    const wasBackgroundClick = state.mode === "pan" && !state.moved;
    endPointerInteraction({ clearHover: false, reheatIfMoved: true });
    if (wasBackgroundClick) {
      onClearSelection();
    }
  }

  function handlePointerCancel(event: ReactPointerEvent<HTMLCanvasElement>) {
    const state = pointerStateRef.current;
    if (state && state.pointerId !== event.pointerId) {
      return;
    }
    try {
      event.currentTarget.releasePointerCapture?.(event.pointerId);
    } catch {
      // See above.
    }
    endPointerInteraction({ clearHover: true, reheatIfMoved: false });
  }

  function handleLostPointerCapture(
    event: ReactPointerEvent<HTMLCanvasElement>,
  ) {
    const state = pointerStateRef.current;
    if (!state || state.pointerId !== event.pointerId) {
      return;
    }
    endPointerInteraction({ clearHover: true, reheatIfMoved: false });
  }

  function handlePointerLeave() {
    if (pointerStateRef.current !== null) {
      return;
    }
    if (hoverNodeIdRef.current !== null || hoverEdgeIdRef.current !== null) {
      hoverNodeIdRef.current = null;
      hoverEdgeIdRef.current = null;
      if (canvasRef.current) {
        canvasRef.current.style.cursor = "grab";
      }
      scheduleDraw();
    }
  }

  function handleKeyDown(event: ReactKeyboardEvent<HTMLCanvasElement>) {
    switch (event.key) {
      case "ArrowLeft":
        event.preventDefault();
        panBy(48, 0);
        break;
      case "ArrowRight":
        event.preventDefault();
        panBy(-48, 0);
        break;
      case "ArrowUp":
        event.preventDefault();
        panBy(0, 48);
        break;
      case "ArrowDown":
        event.preventDefault();
        panBy(0, -48);
        break;
      case "+":
      case "=":
        event.preventDefault();
        zoomBy(1.2);
        break;
      case "-":
      case "_":
        event.preventDefault();
        zoomBy(1 / 1.2);
        break;
      case "0":
      case "f":
      case "F":
        event.preventDefault();
        fitViewAnimated();
        break;
      case "Escape":
        event.preventDefault();
        onClearSelection();
        break;
      default:
        break;
    }
  }

  const pageCount = visibleGraph.nodes.length;
  const linkCount = visibleGraph.edges.length;
  const hostCount = visibleGraph.hosts.length;
  const canvasLabel = `Page link graph with ${pageCount} page${
    pageCount === 1 ? "" : "s"
  } and ${linkCount} link${linkCount === 1 ? "" : "s"} across ${hostCount} host${
    hostCount === 1 ? "" : "s"
  }. Use the accessible page and link list below for keyboard inspection.`;

  return (
    <div ref={wrapperRef} className="mc-chart-canvas-wrap">
      <canvas
        ref={canvasRef}
        id="mc-chart-canvas"
        className="mc-chart-canvas"
        role="img"
        tabIndex={0}
        aria-label={canvasLabel}
        aria-describedby="mc-chart-canvas-instructions"
        onPointerDown={handlePointerDown}
        onPointerMove={handlePointerMove}
        onPointerUp={handlePointerUp}
        onPointerCancel={handlePointerCancel}
        onLostPointerCapture={handleLostPointerCapture}
        onPointerLeave={handlePointerLeave}
        onKeyDown={handleKeyDown}
      />
      <div
        className="mc-chart-toolbar"
        role="group"
        aria-label="Graph view controls"
      >
        <button
          type="button"
          className="mc-chart-tool"
          aria-label="Zoom in"
          title="Zoom in"
          onClick={() => zoomBy(1.25)}
        >
          +
        </button>
        <button
          type="button"
          className="mc-chart-tool"
          aria-label="Zoom out"
          title="Zoom out"
          onClick={() => zoomBy(1 / 1.25)}
        >
          −
        </button>
        <button
          type="button"
          className="mc-chart-tool"
          aria-label="Fit view"
          title="Fit view"
          onClick={fitViewAnimated}
        >
          Fit
        </button>
        <button
          type="button"
          className="mc-chart-tool"
          aria-label="Reset layout"
          title="Reset layout"
          onClick={resetLayout}
        >
          Reset
        </button>
      </div>
    </div>
  );
}
