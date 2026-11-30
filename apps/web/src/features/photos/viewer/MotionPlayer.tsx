import { motionVideoUrl } from "../../../api/photos";
import { cx } from "../../../lib/cx";

export type MotionPlayerProps = {
  assetId: string;
  className?: string;
  label: string;
};

/** The trailing video of a Motion Photo, laid over the still: muted, looping, no controls. */
export function MotionPlayer({ assetId, className, label }: MotionPlayerProps) {
  return (
    <video
      aria-label={label}
      autoPlay
      className={cx("pointer-events-none absolute inset-0 size-full rounded-lg object-contain", className)}
      disablePictureInPicture
      loop
      muted
      playsInline
      preload="auto"
      src={motionVideoUrl(assetId)}
    />
  );
}
