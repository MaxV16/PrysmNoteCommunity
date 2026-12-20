"use client";

import { useCallback } from "react";
import { api } from "@/lib/api";
import { useAppStore } from "@/stores/app-store";

interface Tag {
  id: string;
  name: string;
  color: string | null;
}

export function useTags() {
  const tags = useAppStore((s) => s.tags);
  const setTags = useAppStore((s) => s.setTags);
  const addTag = useAppStore((s) => s.addTag);
  const removeTag = useAppStore((s) => s.removeTag);

  const fetchTags = useCallback(async () => {
    const data = await api.get<Tag[]>("/tags/");
    setTags(data);
  }, [setTags]);

  const createTag = useCallback(
    async (tag: { name: string; color?: string }) => {
      const data = await api.post<Tag>("/tags/", tag);
      addTag(data);
      return data;
    },
    [addTag]
  );

  const deleteTag = useCallback(
    async (id: string) => {
      const previous = useAppStore.getState().tags;
      removeTag(id);
      try {
        await api.delete(`/tags/${id}`);
      } catch (error) {
        // Restore the tag if the server refused the delete so it does not
        // silently vanish until the next reload.
        setTags(previous);
        throw error;
      }
    },
    [removeTag, setTags]
  );

  return { tags, fetchTags, createTag, deleteTag };
}
