import { Check, MapPin, Minus, Plus } from "lucide-react";
import { useLayoutEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { cn } from "@/lib/utils";

export interface Coordinates {
  latitude: number;
  longitude: number;
}

export interface AtlasPlace extends Coordinates {
  /** Local feature identity. Only the supplied mapping can resolve a file. */
  id: string;
  label: string;
}

export interface AtlasLand {
  id: string;
  outline: readonly Coordinates[];
}

export function isGeographicPoint({ latitude, longitude }: Coordinates) {
  return (
    Number.isFinite(latitude) &&
    Math.abs(latitude) <= 90 &&
    Number.isFinite(longitude) &&
    Math.abs(longitude) <= 180
  );
}

interface PlaceMapProps {
  places: readonly AtlasPlace[];
  land: readonly AtlasLand[];
  selected: readonly string[];
  highlighted: string | null;
  onToggle: (id: string) => void;
}

// Local equirectangular sheet. Fit the whole scene, independent of the selected pins.
// The margins leave room for names even at the outermost coordinates.
function projection(points: readonly Coordinates[], zoom: number) {
  const lat = points.map((point) => point.latitude);
  const lon = points.map((point) => point.longitude);
  const north = Math.max(...lat);
  const south = Math.min(...lat);
  const west = Math.min(...lon);
  const east = Math.max(...lon);
  const centerLat = (north + south) / 2;
  const centerLon = (west + east) / 2;
  const longitudeScale = Math.cos((centerLat * Math.PI) / 180);
  const scale =
    zoom / Math.max(((east - west) * longitudeScale) / 540, (north - south) / 270, 0.000001);
  const width = 720 * zoom;
  const height = 360 * zoom;
  return {
    width,
    height,
    x: (longitude: number) => width / 2 + (longitude - centerLon) * longitudeScale * scale,
    y: (latitude: number) => height / 2 + (centerLat - latitude) * scale,
    latitude: (y: number) => centerLat + (height / 2 - y) / scale,
    longitude: (x: number) => centerLon + (x - width / 2) / (scale * longitudeScale),
  };
}

export function PlaceMap({ places, land, selected, highlighted, onToggle }: PlaceMapProps) {
  const [zoom, setZoom] = useState(1);
  const viewport = useRef<HTMLFieldSetElement>(null);
  const previousZoom = useRef(zoom);
  // Zoom around the current viewport center. A highlight never pans the map.
  useLayoutEffect(() => {
    const pane = viewport.current;
    const ratio = zoom / previousZoom.current;
    previousZoom.current = zoom;
    if (!pane || ratio === 1) return;
    pane.scrollLeft = (pane.scrollLeft + pane.clientWidth / 2) * ratio - pane.clientWidth / 2;
    pane.scrollTop = (pane.scrollTop + pane.clientHeight / 2) * ratio - pane.clientHeight / 2;
  }, [zoom]);
  const outlines = land.filter(
    ({ outline }) => outline.length >= 3 && outline.every(isGeographicPoint),
  );
  const points = [...places, ...outlines.flatMap(({ outline }) => outline)];
  if (points.length === 0) return <p>No places to display.</p>;
  const map = projection(points, zoom);
  const { width, height } = map;

  return (
    <>
      <div className="flex items-center gap-2">
        <h2 className="mr-auto text-title">Atlas</h2>
        <Button
          type="button"
          variant="outline"
          size="icon-sm"
          aria-label="Zoom out"
          disabled={zoom === 1}
          onClick={() => setZoom(zoom - 1)}
        >
          <Minus aria-hidden />
        </Button>
        <output aria-label="Map zoom" className="font-mono text-sm">
          {zoom}×
        </output>
        <Button
          type="button"
          variant="outline"
          size="icon-sm"
          aria-label="Zoom in"
          disabled={zoom === 4}
          onClick={() => setZoom(zoom + 1)}
        >
          <Plus aria-hidden />
        </Button>
      </div>
      <fieldset
        ref={viewport}
        aria-label="Place map"
        className="min-w-0 max-w-[722px] max-h-[362px] overflow-auto rounded-lg border bg-card"
      >
        <svg aria-label="Atlas places" className="mx-auto block" width={width} height={height}>
          <title>Atlas places</title>
          <svg aria-hidden="true">
            <title>Coast and coordinates</title>
            {outlines.map(({ id, outline }) => (
              <polygon
                key={id}
                className="fill-primary/10 stroke-primary/60"
                points={outline
                  .map(({ longitude, latitude }) => `${map.x(longitude)},${map.y(latitude)}`)
                  .join(" ")}
              />
            ))}
            {Array.from({ length: 5 * zoom }, (_, i) => 72 + i * 144).map((x) => (
              <g key={x}>
                <line x1={x} x2={x} y2={height} className="stroke-foreground/15" />
                <text
                  x={x}
                  y={16}
                  textAnchor="middle"
                  className="fill-muted-foreground font-mono text-meta"
                >
                  {map.longitude(x).toFixed(3)}°
                </text>
              </g>
            ))}
            {Array.from({ length: 3 * zoom }, (_, i) => 60 + i * 120).map((y) => (
              <g key={y}>
                <line y1={y} y2={y} x2={width} className="stroke-foreground/15" />
                <text x={6} y={y - 5} className="fill-muted-foreground font-mono text-meta">
                  {map.latitude(y).toFixed(3)}°
                </text>
              </g>
            ))}
          </svg>
          {places.map(({ id, label, latitude, longitude }) => {
            const pressed = selected.includes(id);
            const active = id === highlighted;
            return (
              <g key={id} transform={`translate(${map.x(longitude)} ${map.y(latitude)})`}>
                <circle r={4} className="fill-foreground stroke-background" />
                {active && <circle r={9} className="fill-none stroke-primary stroke-2" />}
                <foreignObject
                  x={-84}
                  y={-44}
                  width={168}
                  height={42}
                  className="pointer-events-none"
                >
                  <div className="flex justify-center p-1">
                    <Button
                      type="button"
                      size="sm"
                      variant={pressed ? "default" : "outline"}
                      className={cn(
                        "pointer-events-auto max-w-full border-foreground",
                        active && "outline-2 outline-offset-2 outline-foreground",
                      )}
                      aria-pressed={pressed}
                      title={`${label} (${latitude}°, ${longitude}°)`}
                      aria-current={active ? "location" : undefined}
                      disabled={!pressed && selected.length === 2}
                      onClick={() => onToggle(id)}
                    >
                      {pressed ? <Check aria-hidden /> : <MapPin aria-hidden />}
                      <span className="truncate">{label}</span>
                    </Button>
                  </div>
                </foreignObject>
              </g>
            );
          })}
        </svg>
      </fieldset>
    </>
  );
}
