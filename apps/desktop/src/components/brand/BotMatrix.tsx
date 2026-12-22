import type { CSSProperties } from "react";
import { botToneVar, type BotTone } from "./BotAvatar";

interface Seat {
  tone?: BotTone;
  active?: boolean;
  waiting?: boolean;
}

// 5×5 seat floor; most seats are taken by bots, one is lit as "working",
// one is an open seat waiting for the next bot.
const SEATS: Seat[] = [
  { tone: "teal" },
  {},
  { tone: "amber" },
  {},
  { tone: "slate" },
  {},
  { tone: "orchid" },
  {},
  { tone: "indigo", active: true },
  {},
  { tone: "graphite" },
  {},
  { tone: "teal" },
  {},
  { waiting: true },
  {},
  { tone: "indigo" },
  {},
  { tone: "amber" },
  {},
  { tone: "slate" },
  {},
  { tone: "orchid" },
  {},
  { tone: "graphite" },
];

// Signal traces running through the gaps between seats (plane coordinates).
// tile 64 + gap 16 → gap centres at 72 / 152 / 232 / 312.
const TRACES: { axis: "x" | "y"; at: number; dur: number; delay: number; tone?: BotTone }[] = [
  { axis: "x", at: 72, dur: 5.6, delay: -1.2, tone: "teal" },
  { axis: "x", at: 232, dur: 6.8, delay: -3.8 },
  { axis: "x", at: 312, dur: 7.4, delay: -6.0, tone: "indigo" },
  { axis: "y", at: 152, dur: 6.2, delay: -0.4, tone: "indigo" },
  { axis: "y", at: 72, dur: 7.6, delay: -5.1 },
  { axis: "y", at: 312, dur: 6.0, delay: -2.6, tone: "teal" },
];

/** Isometric "seat matrix" hero illustration for the entry screen. */
export function BotMatrix() {
  let botIndex = 0;
  return (
    <div className="bs-matrix" aria-hidden="true" data-testid="bot-matrix">
      <div className="bs-matrix-plane">
        <div className="bs-matrix-floor" />
        {TRACES.map((trace, i) => (
          <i
            key={`t${i}`}
            className="bs-matrix-trace"
            data-axis={trace.axis}
            data-tone={trace.tone}
            style={
              {
                "--at": `${trace.at}px`,
                "--dur": `${trace.dur}s`,
                "--delay": `${trace.delay}s`,
              } as CSSProperties
            }
          />
        ))}
        {SEATS.map((seat, i) => {
          const occupied = Boolean(seat.tone);
          const order = occupied ? botIndex++ : 0;
          const style = {
            "--delay": `${-order * 0.9}s`,
            "--blink": `${order * 1.3 + 0.4}s`,
            "--bot-tone": occupied ? botToneVar(seat.tone) : undefined,
          } as CSSProperties;
          return (
            <div
              key={i}
              className="bs-matrix-seat"
              data-occupied={occupied ? "true" : undefined}
              data-active={seat.active ? "true" : undefined}
              data-waiting={seat.waiting ? "true" : undefined}
              style={style}
            >
              {occupied && (
                <div className="bs-matrix-bot">
                  <div className="bs-matrix-head">
                    <span className="bs-matrix-eyes">
                      <i />
                      <i />
                    </span>
                  </div>
                </div>
              )}
            </div>
          );
        })}
      </div>
    </div>
  );
}
