export interface DetectedAudioRecordingFormat {
  mimeType: string;
  extension: "webm" | "mp4" | "ogg" | "wav";
  codec: "opus" | "aac" | "pcm";
  fallbackReason?: string;
}

export type MimeSupportChecker = (mimeType: string) => boolean;

const PREFERRED_AUDIO_FORMATS: Array<{
  mimeType: string;
  extension: "webm" | "mp4" | "ogg";
  codec: "opus" | "aac";
  fallbackReason?: string;
}> = [
  { mimeType: "audio/webm;codecs=opus", extension: "webm", codec: "opus" },
  { mimeType: "audio/webm", extension: "webm", codec: "opus" },
  {
    mimeType: "audio/mp4;codecs=mp4a.40.2",
    extension: "mp4",
    codec: "aac",
    fallbackReason: "legacy-webkit-mp4-fallback",
  },
  {
    mimeType: "audio/mp4",
    extension: "mp4",
    codec: "aac",
    fallbackReason: "legacy-webkit-mp4-fallback",
  },
  { mimeType: "audio/ogg;codecs=opus", extension: "ogg", codec: "opus" },
];

/**
 * Probes the best supported MediaRecorder MIME type for voice notes and
 * real-time audio capture. Prioritizes `audio/webm` (Opus) and automatically
 * falls back to `audio/mp4` on older macOS 14/15 WebKit engines.
 */
export function detectPreferredAudioFormat(
  isTypeSupported?: MimeSupportChecker,
): DetectedAudioRecordingFormat {
  const checker: MimeSupportChecker | null =
    isTypeSupported ??
    (typeof MediaRecorder !== "undefined" && typeof MediaRecorder.isTypeSupported === "function"
      ? (mime) => MediaRecorder.isTypeSupported(mime)
      : null);

  if (checker) {
    for (const candidate of PREFERRED_AUDIO_FORMATS) {
      try {
        if (checker(candidate.mimeType)) {
          return {
            mimeType: candidate.mimeType,
            extension: candidate.extension,
            codec: candidate.codec,
            fallbackReason: candidate.fallbackReason,
          };
        }
      } catch {
        // Ignore broken WebKit probe exceptions and continue down the chain
      }
    }
  }

  return {
    mimeType: "audio/mp4",
    extension: "mp4",
    codec: "aac",
    fallbackReason: "default-mp4-fallback",
  };
}
