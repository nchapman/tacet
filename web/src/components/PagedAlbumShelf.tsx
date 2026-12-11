import type { ComponentProps } from "react";
import { AlbumGrid } from "@/components/AlbumShelf";
import { PagedShelf, type ShelfHeaderProps } from "@/components/PagedShelf";

type PagedAlbumShelfProps = ShelfHeaderProps & Pick<ComponentProps<typeof AlbumGrid>, "albums" | "onOpenAlbum" | "onPlay">;

export function PagedAlbumShelf({ albums, onOpenAlbum, onPlay, ...header }: PagedAlbumShelfProps) {
  return (
    <PagedShelf {...header} items={albums} fallbackColumns={6} renderPage={page => (
      <AlbumGrid albums={page} onOpenAlbum={onOpenAlbum} onPlay={onPlay} />
    )} />
  );
}
