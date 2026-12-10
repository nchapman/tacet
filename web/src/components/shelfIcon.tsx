import { Compass, Crown, Gem, LibraryBig, Sparkles, TrendingUp, Trophy } from "lucide-react";

/** Icon + accent color for an editorial discover shelf, shared across Home/Qobuz views. */
export function shelfIcon(slug: string) {
  switch (slug) {
    case "new-releases":
      return <Sparkles className="h-4 w-4 text-sky-400" />;
    case "most-streamed":
      return <TrendingUp className="h-4 w-4 text-rose-400" />;
    case "album-of-the-week":
      return <Crown className="h-4 w-4 text-[#dfc07b]" />;
    case "qobuzissims":
      return <Gem className="h-4 w-4 text-[#dfc07b]" />;
    case "press-awards":
      return <Trophy className="h-4 w-4 text-amber-400" />;
    case "ideal-discography":
      return <LibraryBig className="h-4 w-4 text-violet-400" />;
    default:
      return <Compass className="h-4 w-4 text-white/80" />;
  }
}