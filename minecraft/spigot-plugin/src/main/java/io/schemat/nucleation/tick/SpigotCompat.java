package io.schemat.nucleation.tick;

import java.awt.Color;
import net.md_5.bungee.api.chat.BaseComponent;
import org.bukkit.NamespacedKey;
import org.bukkit.inventory.meta.ItemMeta;

/** What the running server supports. The plugin loads from 1.21, but some visuals need later APIs. */
final class SpigotCompat {
    /** Sprites in chat components, MC 1.21.9. */
    static final boolean SPRITE_COMPONENTS = hasClass("net.md_5.bungee.api.chat.ObjectComponent");
    /** Custom item models with colour data, which the region shader is drawn with, MC 1.21.4. */
    static final boolean SHADER_ITEMS = hasMethod(ItemMeta.class, "setItemModel", NamespacedKey.class)
            && hasMethod(ItemMeta.class, "getCustomModelDataComponent");
    private static final boolean TEXT_SHADOWS = hasMethod(BaseComponent.class, "setShadowColor", Color.class);

    private SpigotCompat() {}

    static void setShadow(BaseComponent component, Color color) {
        if (TEXT_SHADOWS) {
            component.setShadowColor(color);
        }
    }

    private static boolean hasClass(String name) {
        try {
            Class.forName(name, false, SpigotCompat.class.getClassLoader());
            return true;
        } catch (ClassNotFoundException e) {
            return false;
        }
    }

    private static boolean hasMethod(Class<?> type, String name, Class<?>... parameters) {
        try {
            type.getMethod(name, parameters);
            return true;
        } catch (NoSuchMethodException e) {
            return false;
        }
    }
}
