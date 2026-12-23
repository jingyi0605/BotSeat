import { memo, useId, type ReactNode } from "react";
import { decodeRobot, robotPalette, type Motif } from "./robotLooks";
import { cn } from "../../lib/cn";

/** Theme-invariant avatar tones defined in `styles/tokens.css`. */
export const BOT_TONES = ["indigo", "amber", "orchid", "teal", "slate", "graphite"] as const;
export type BotTone = (typeof BOT_TONES)[number];

export function botToneVar(tone: string | null | undefined): string {
  const known = (BOT_TONES as readonly string[]).includes(tone ?? "") ? tone : "indigo";
  return `var(--avatar-${known})`;
}

function Pair({ children }: { children: ReactNode }) {
  return (
    <>
      {children}
      <g transform="translate(112 0) scale(-1 1)">{children}</g>
    </>
  );
}

const star = "M0 -11 3 -4 11 -3 5 2 7 10 0 6 -7 10 -5 2 -11 -3 -3 -4Z";
const ink = "#202b40";

function Headgear({ motif }: { motif: Motif }) {
  switch (motif) {
    case "orbit":
      return (
        <>
          <path d="M56 34V15" stroke={ink} strokeWidth="5" />
          <circle cx="56" cy="15" r="11" />
          <ellipse
            cx="56"
            cy="15"
            rx="19"
            ry="5"
            transform="rotate(-18 56 15)"
            fill="none"
            stroke="#ffe6a3"
            strokeWidth="3"
          />
        </>
      );
    case "cat":
      return (
        <Pair>
          <path d="M12 60Q8 5 18 9Q34 14 49 34Z" />
          <path d="M19 42 18 18 37 33Z" fill="#ffb4bb" />
        </Pair>
      );
    case "bunny":
      return (
        <Pair>
          <rect x="24" y="2" width="20" height="47" rx="10" transform="rotate(-13 34 26)" />
          <path d="M31 12 36 33" stroke="#ffd5da" strokeWidth="7" />
        </Pair>
      );
    case "bear":
      return (
        <Pair>
          <circle cx="25" cy="30" r="20" fill={ink} stroke="#74849b" strokeWidth="1.5" />
          <circle cx="25" cy="30" r="12" />
        </Pair>
      );
    case "sprout":
      return (
        <>
          <path d="M56 36Q55 21 66 16" fill="none" stroke="#469f72" strokeWidth="5" />
          <path d="M56 25Q57 4 87 5Q83 27 56 25" fill="#86db86" />
          <path d="M56 28Q52 11 29 13Q32 30 56 28" fill="#47bd8b" />
        </>
      );
    case "crown":
      return (
        <>
          <path
            d="M36 35 30 9 46 20 56 4 66 20 82 9 76 35Z"
            fill="#ffcc55"
            stroke="#ffe698"
            strokeWidth="3"
          />
          <path d="m56 16 5 6-5 6-5-6Z" fill="#e26a59" />
        </>
      );
    case "star":
      return (
        <>
          <path d="M53 34Q54 12 72 17" fill="none" stroke={ink} strokeWidth="4" />
          <path
            d={star}
            transform="translate(74 17) rotate(10) scale(1.35)"
            fill="#ffda68"
            stroke="#fff4ae"
            strokeWidth="1.5"
          />
        </>
      );
    case "twin":
      return (
        <Pair>
          <path d="M37 35 23 14" stroke={ink} strokeWidth="5" />
          <circle cx="23" cy="14" r="9" />
          <circle cx="21" cy="12" r="3" fill="white" opacity=".7" />
        </Pair>
      );
    case "headphones":
      return (
        <>
          <path d="M9 69C4 -4 108 -4 103 69" stroke={ink} strokeWidth="10" fill="none" />
          <path d="M9 55C14 -2 98 -2 103 55" stroke="currentColor" strokeWidth="4" fill="none" />
          <Pair>
            <rect x="1" y="48" width="18" height="38" rx="9" stroke={ink} strokeWidth="2" />
          </Pair>
        </>
      );
    case "wings":
      return (
        <Pair>
          <path d="M27 65Q1 57 2 24L28 41 21 22 48 36Z" stroke="currentColor" strokeWidth="2" />
          <path d="M9 37 24 49" stroke="white" strokeWidth="3" opacity=".7" />
        </Pair>
      );
    case "bolt":
      return (
        <Pair>
          <path
            d="M28 43 10 21 21 21 16 3 45 29 32 29 40 42Z"
            fill="#ffcc52"
            stroke="#fff0ad"
            strokeWidth="2"
          />
        </Pair>
      );
    case "propeller":
      return (
        <>
          <path d="M56 32V14" stroke={ink} strokeWidth="5" />
          <g transform="rotate(-10 56 14)">
            <Pair>
              <path d="M56 14C16 -10 13 35 56 14" />
            </Pair>
            <circle cx="56" cy="14" r="6" fill="#ffd36a" />
          </g>
        </>
      );
    case "flower":
      return (
        <g transform="translate(38 21)">
          {[0, 72, 144, 216, 288].map((a) => (
            <circle key={a} cy="-11" r="8" transform={`rotate(${a})`} fill="#ffaccc" />
          ))}
          <circle r="8" fill="#ffdf7d" />
        </g>
      );
    case "horns":
      return (
        <Pair>
          <path d="M16 49Q4 37 14 6Q17 24 44 27Z" />
          <path d="M12 24 20 30" stroke="#fff1cd" strokeWidth="4" />
        </Pair>
      );
    case "fin":
      return <path d="M33 34Q37 9 75 4Q63 21 81 38Z" />;
    case "pixel":
      return (
        <Pair>
          <path d="M31 40V22H19V9H32V20H44V40Z" />
        </Pair>
      );
  }
}

function Eye({ style, right }: { style: number; right: boolean }) {
  switch (style) {
    case 1:
      return <path d="M-7 3Q0 -11 7 3" fill="none" stroke="currentColor" strokeWidth="5" />;
    case 2:
      return (
        <>
          <circle r="8" />
          <circle cx="2" cy="-2" r="4" fill={ink} />
        </>
      );
    case 3:
      return <path d={star} transform="scale(.85)" />;
    case 4:
      return <path d="M0 8C-22 -6 -5 -14 0 -6C5 -14 22 -6 0 8" fill="#ffa1bc" />;
    case 5:
      if (right) return <path d="M-6 0 5 -4M-6 0 5 4" stroke="currentColor" strokeWidth="4" />;
      break;
    case 6:
      return <path d="M-6 -7H6V7H-6Z" />;
    case 7:
      return <path d="M-7 1H7" stroke="currentColor" strokeWidth="6" />;
  }
  return <rect x="-5.5" y="-9" width="11" height="18" rx="5.5" />;
}

export interface BotAvatarProps {
  icon?: string | null;
  color?: string | null;
  size?: number;
  className?: string;
  children?: ReactNode;
  /** `thinking` animates the robot (ponder tilt + glancing eyes) while a run is active. */
  mode?: "still" | "thinking";
}

export function BotAvatar({ icon, color, size = 40, className, children, mode }: BotAvatarProps) {
  const parts = decodeRobot(icon);
  if (!parts) return children ?? null;
  return (
    <RobotArt {...parts} icon={icon} color={color} size={size} className={className} mode={mode} />
  );
}

type RobotArtProps = BotAvatarProps & NonNullable<ReturnType<typeof decodeRobot>>;

const RobotArt = memo(function RobotArt({
  icon,
  color,
  size,
  className,
  motif,
  shell,
  eyes,
  smile,
  cheeks,
  mode,
}: RobotArtProps) {
  const id = useId();
  const [light, dark, lights] = robotPalette(color);
  const radius = [28, 36, 19, 12][shell];
  const paint = `url(#${id}-paint)`;
  return (
    <svg
      aria-hidden="true"
      className={cn("bs-bot-avatar", className)}
      width={size}
      height={size}
      viewBox="0 0 112 112"
      data-robot-icon={icon}
      data-avatar-mode={mode ?? "still"}
      color={light}
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <defs>
        <linearGradient id={`${id}-paint`} x2=".28" y2="1">
          <stop stopColor={light} />
          <stop offset="1" stopColor={dark} />
        </linearGradient>
        <linearGradient id={`${id}-visor`} x2="0" y2="1">
          <stop stopColor="#0c1425" />
          <stop offset="1" stopColor="#30415b" />
        </linearGradient>
      </defs>
      <g fill={paint}>
        <Headgear motif={motif} />
        {motif !== "headphones" && (
          <Pair>
            <rect x="4" y="52" width="16" height="26" rx="8" />
            <rect x="7" y="59" width="3" height="12" rx="1.5" fill={ink} opacity=".55" />
          </Pair>
        )}
        <rect x="11" y="28" width="90" height="76" rx={radius} fill={dark} />
        <rect
          x="11"
          y="26"
          width="90"
          height="74"
          rx={radius}
          stroke="white"
          strokeOpacity=".28"
          strokeWidth="2"
        />
      </g>
      <rect
        x="20"
        y="40"
        width="72"
        height="49"
        rx={radius * 0.68}
        fill={`url(#${id}-visor)`}
        stroke={light}
        strokeWidth="2"
      />
      <path d="M36 46Q52 43 73 46" fill="none" stroke="white" opacity=".14" strokeWidth="3" />
      <g color={lights} fill={lights}>
        <g className="bs-robot-eyes">
          <g transform="translate(40 61)">
            <Eye style={eyes} right={false} />
          </g>
          <g transform="translate(72 61)">
            <Eye style={eyes} right />
          </g>
        </g>
        <path
          d={
            ["M50 74Q56 81 62 74", "M48 74Q52 80 56 74Q60 80 64 74", "M53 76H59", "M50 73H62Q56 85 50 73"][
              smile
            ]
          }
          fill={smile === 3 ? lights : "none"}
          stroke={lights}
          strokeWidth="2.8"
        />
        <Pair>
          {cheeks === 0 && <ellipse cx="34" cy="74" rx="5" ry="2.5" fill="#ff9aad" />}
          {cheeks === 1 && <path d="M32 72 30 76M37 72 35 76" stroke="#ffbca8" strokeWidth="2" />}
          {cheeks === 2 && <circle cx="33" cy="74" r="2.5" />}
        </Pair>
      </g>
    </svg>
  );
});
