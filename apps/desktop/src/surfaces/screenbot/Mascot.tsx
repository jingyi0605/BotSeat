import { forwardRef, memo, useEffect, useId, useImperativeHandle, useRef } from "react";
import { clamp } from "./motion";

export interface MascotHandle {
  root: HTMLDivElement | null;
  /** Look toward a point in overlay coordinates, or straight ahead with null. */
  look(point: { x: number; y: number } | null, origin?: { x: number; y: number }): void;
  blink(): void;
  /** A quick orbital-ring wobble spring, for keystrokes and landings. */
  boing(strength?: number): void;
  setHappy(happy: boolean): void;
}

/**
 * BotSeat's signature cosmic orb-bot mascot: a luminous midnight-indigo glass sphere
 * encircled by a tilted glowing orbital ring with bright vertical pill eyes.
 * Idle costs nothing per frame: gaze is a CSS transition, blinks toggle a class on a timer,
 * and the spring loop runs only while the orbital ring wobbles after a `boing()`.
 */
export const Mascot = memo(
  forwardRef<MascotHandle, { size: number; className?: string }>(function Mascot(
    { size, className },
    forwarded,
  ) {
    const id = useId().replace(/:/g, "");
    const root = useRef<HTMLDivElement>(null);
    const ringBack = useRef<SVGGElement>(null);
    const ringFront = useRef<SVGGElement>(null);
    const eyes = useRef<SVGGElement>(null);
    const eyeShapes = useRef<SVGGElement>(null);
    const happyEyes = useRef<SVGGElement>(null);
    const motion = useRef({ angle: 0, velocity: 0, frame: 0, last: 0, gaze: "" });

    const setRingAngle = (deltaDeg: number) => {
      const transform =
        Math.abs(deltaDeg) < 0.01 ? "rotate(-14 50 54)" : `rotate(${(-14 + deltaDeg).toFixed(2)} 50 54)`;
      ringBack.current?.setAttribute("transform", transform);
      ringFront.current?.setAttribute("transform", transform);
    };

    const spin = () => {
      const state = motion.current;
      if (state.frame) return;
      state.last = performance.now();
      const tick = (now: number) => {
        const dt = Math.min(0.05, (now - state.last) / 1_000);
        state.last = now;
        state.velocity += (-150 * state.angle - 10 * state.velocity) * dt;
        state.angle += state.velocity * dt;
        setRingAngle(state.angle);
        if (Math.abs(state.angle) < 0.05 && Math.abs(state.velocity) < 0.5) {
          state.angle = 0;
          state.velocity = 0;
          state.frame = 0;
          setRingAngle(0);
          return;
        }
        state.frame = requestAnimationFrame(tick);
      };
      state.frame = requestAnimationFrame(tick);
    };

    useImperativeHandle(
      forwarded,
      () => ({
        get root() {
          return root.current;
        },
        look(point, origin) {
          const element = root.current;
          let x = 0;
          let y = 0;
          if (point && element) {
            let face = origin;
            if (!face) {
              const box = element.getBoundingClientRect();
              face = { x: box.left + box.width / 2, y: box.top + box.height * 0.48 };
            }
            const dx = point.x - face.x;
            const dy = point.y - face.y;
            const distance = Math.hypot(dx, dy) || 1;
            const reach = clamp(distance / 160, 0, 1);
            x = (dx / distance) * 5.0 * reach;
            y = (dy / distance) * 3.4 * reach;
          }
          x = Math.round(x * 2) / 2;
          y = Math.round(y * 2) / 2;
          const gaze = `${x},${y}`;
          if (gaze === motion.current.gaze) return;
          motion.current.gaze = gaze;
          eyes.current?.style.setProperty(
            "transform",
            `translate(${x.toFixed(1)}px, ${y.toFixed(1)}px)`,
          );
        },
        blink() {
          const shapes = eyeShapes.current;
          if (!shapes) return;
          shapes.classList.add("is-blinking");
          window.setTimeout(() => shapes.classList.remove("is-blinking"), 140);
        },
        boing(strength = 1) {
          motion.current.velocity += (Math.random() > 0.5 ? 1 : -1) * 190 * strength;
          spin();
        },
        setHappy(happy) {
          root.current?.toggleAttribute("data-happy", happy);
        },
      }),
      [],
    );

    useEffect(() => {
      let timer = 0;
      const schedule = (delay: number) => {
        timer = window.setTimeout(() => {
          const shapes = eyeShapes.current;
          if (document.hidden) {
            schedule(30_000);
            return;
          }
          if (shapes) {
            shapes.classList.add("is-blinking");
            window.setTimeout(() => shapes.classList.remove("is-blinking"), 140);
          }
          schedule(Math.random() < 0.18 ? 280 : 2_200 + Math.random() * 3_200);
        }, delay);
      };
      schedule(1_400 + Math.random() * 2_000);
      const state = motion.current;
      return () => {
        window.clearTimeout(timer);
        cancelAnimationFrame(state.frame);
        state.frame = 0;
      };
    }, []);

    return (
      <div
        ref={root}
        className={`screenbot-mascot ${className ?? ""}`}
        style={{ width: size, height: size }}
        aria-hidden="true"
      >
        <div className="screenbot-mascot-body">
          <svg viewBox="0 0 100 100" width={size} height={size} overflow="visible">
            <defs>
              {/* Deep cosmic indigo-to-violet core sphere matching BotSeat's app icon */}
              <radialGradient id={`${id}-orb`} cx="36%" cy="30%" r="72%" fx="28%" fy="24%">
                <stop offset="0%" stopColor="#6c7ae0" />
                <stop offset="30%" stopColor="#323b7a" />
                <stop offset="68%" stopColor="#1b2250" />
                <stop offset="100%" stopColor="#282f70" />
              </radialGradient>

              {/* Warm pearl-peach top-left rim light */}
              <radialGradient id={`${id}-warm`} cx="18%" cy="22%" r="48%">
                <stop offset="0%" stopColor="#fff4e4" stopOpacity="0.92" />
                <stop offset="38%" stopColor="#d8c3ff" stopOpacity="0.46" />
                <stop offset="100%" stopColor="#7a7cff" stopOpacity="0" />
              </radialGradient>

              {/* Cool sky-blue bottom & violet right rim bounce */}
              <radialGradient id={`${id}-cool`} cx="56%" cy="88%" r="54%">
                <stop offset="0%" stopColor="#78ccff" stopOpacity="0.78" />
                <stop offset="48%" stopColor="#8a7dff" stopOpacity="0.34" />
                <stop offset="100%" stopColor="#1a1f4a" stopOpacity="0" />
              </radialGradient>

              {/* Translucent spherical rim stroke */}
              <linearGradient id={`${id}-rim`} x1="0.15" y1="0.05" x2="0.85" y2="0.95">
                <stop offset="0%" stopColor="#fff7eb" stopOpacity="0.95" />
                <stop offset="38%" stopColor="#b8d0ff" stopOpacity="0.72" />
                <stop offset="72%" stopColor="#c9a0ff" stopOpacity="0.65" />
                <stop offset="100%" stopColor="#76ccff" stopOpacity="0.9" />
              </linearGradient>

              {/* Luminous orbital ring gradient */}
              <linearGradient id={`${id}-ring`} x1="0" y1="0.3" x2="1" y2="0.7">
                <stop offset="0%" stopColor="#a8deff" />
                <stop offset="32%" stopColor="#e8f3ff" />
                <stop offset="68%" stopColor="#c5b4ff" />
                <stop offset="100%" stopColor="#86d2ff" />
              </linearGradient>

              {/* Glowing vertical pill eyes */}
              <linearGradient id={`${id}-eye`} x1="0" y1="0" x2="0" y2="1">
                <stop offset="0%" stopColor="#ffffff" />
                <stop offset="100%" stopColor="#d4e6ff" />
              </linearGradient>

              <filter id={`${id}-glow`} x="-35%" y="-35%" width="170%" height="170%">
                <feGaussianBlur stdDeviation="2.1" result="blur" />
                <feMerge>
                  <feMergeNode in="blur" />
                  <feMergeNode in="SourceGraphic" />
                </feMerge>
              </filter>

              <clipPath id={`${id}-clip`}>
                <circle cx="50" cy="52" r="34" />
              </clipPath>
            </defs>

            {/* Back half of the tilted luminous orbital ring */}
            <g ref={ringBack} transform="rotate(-14 50 54)">
              <path
                d="M 5 54 A 45 14 0 0 1 95 54"
                fill="none"
                stroke={`url(#${id}-ring)`}
                strokeWidth="3.2"
                strokeLinecap="round"
                opacity="0.52"
                filter={`url(#${id}-glow)`}
              />
            </g>

            {/* Cosmic glass sphere body */}
            <circle cx="50" cy="52" r="34" fill={`url(#${id}-orb)`} />
            <g clipPath={`url(#${id}-clip)`}>
              <circle cx="50" cy="52" r="34" fill={`url(#${id}-warm)`} />
              <circle cx="50" cy="52" r="34" fill={`url(#${id}-cool)`} />
              {/* Subtle top-left specular crescent */}
              <ellipse
                cx="35"
                cy="32"
                rx="13"
                ry="6.5"
                transform="rotate(-34 35 32)"
                fill="#ffffff"
                opacity="0.26"
              />
            </g>
            <circle
              cx="50"
              cy="52"
              r="33.3"
              fill="none"
              stroke={`url(#${id}-rim)`}
              strokeWidth="1.5"
            />

            {/* Vertical rounded-pill luminous eyes (BotSeat signature 3/4 gaze) */}
            <g ref={eyes} className="screenbot-mascot-gaze" filter={`url(#${id}-glow)`}>
              <g ref={eyeShapes} className="screenbot-mascot-eyes">
                <rect x="44" y="38.5" width="7.2" height="16.2" rx="3.6" fill={`url(#${id}-eye)`} />
                <rect x="59.5" y="38.5" width="7.2" height="16.2" rx="3.6" fill={`url(#${id}-eye)`} />
              </g>
              <g
                ref={happyEyes}
                className="screenbot-mascot-happy"
                fill="none"
                stroke={`url(#${id}-eye)`}
                strokeWidth="3"
                strokeLinecap="round"
              >
                <path d="M 43 49 Q 47.6 42.2 52.2 49" />
                <path d="M 58.5 49 Q 63.1 42.2 67.7 49" />
              </g>
            </g>

            {/* Front gleaming half of the orbital ring */}
            <g ref={ringFront} transform="rotate(-14 50 54)">
              <path
                d="M 5 54 A 45 14 0 0 0 95 54"
                fill="none"
                stroke="#85d2ff"
                strokeWidth="5.2"
                strokeLinecap="round"
                opacity="0.34"
                filter={`url(#${id}-glow)`}
              />
              <path
                d="M 5 54 A 45 14 0 0 0 95 54"
                fill="none"
                stroke={`url(#${id}-ring)`}
                strokeWidth="2.4"
                strokeLinecap="round"
                filter={`url(#${id}-glow)`}
              />
            </g>
          </svg>
        </div>
      </div>
    );
  }),
);
