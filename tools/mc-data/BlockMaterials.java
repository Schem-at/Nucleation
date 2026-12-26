// Source-file dependency of BlockPhysics.java. Resolve placement once per
// block definition, then store only the state properties that change cost.
import com.google.gson.Gson;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import java.io.InputStreamReader;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.*;
import java.util.function.Consumer;
import java.util.function.ToIntFunction;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.resources.ResourceKey;
import net.minecraft.world.item.*;
import net.minecraft.world.level.LevelReader;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.*;
import static net.minecraft.world.level.block.state.properties.BlockStateProperties.*;

final class BlockMaterials {
    record ItemInfo(int stack_size, String block_id) {}
    record Ingredient(String item, Object item_count) {}
    record Catalog(Map<String,ItemInfo> items, Map<String,List<Ingredient>> blocks) {}
    record Fixed(String kind, int count) {}
    record ByProperty(String kind, String property, String fallback, Map<String,Integer> values) {}
    record Faces(String kind, List<String> properties) {}
    private static final Fixed ONE = new Fixed("fixed", 1);

    private static String id(Item item) { return BuiltInRegistries.ITEM.getKey(item).toString(); }
    private static String id(Block block) { return BuiltInRegistries.BLOCK.getKey(block).toString(); }

    // Loot is evidence for ingredients and part conditions. Inverting all
    // drops would count mined ore, crop yields and tool-specific bonuses.
    private static List<JsonObject> loot(Block block) throws Exception {
        if (block.getLootTable().isEmpty()) return List.of();
        var key = block.getLootTable().get().identifier();
        String resource = "/" + key.getNamespace() + "/loot_table/" + key.getPath() + ".json";
        var entries = new ArrayList<JsonObject>();
        try (var stream = Block.class.getResourceAsStream("/data" + resource)) {
            if (stream == null) throw new IllegalStateException("Missing loot table " + resource);
            var root = JsonParser.parseReader(new InputStreamReader(stream, StandardCharsets.UTF_8));
            collect(root, entries);
        }
        return entries;
    }

    private static void collect(JsonElement value, List<JsonObject> entries) {
        if (value.isJsonArray()) {
            for (var child : value.getAsJsonArray()) collect(child, entries);
        } else if (value.isJsonObject()) {
            var node = value.getAsJsonObject();
            if (node.has("name") && node.has("type") && node.get("type").getAsString().equals("minecraft:item"))
                entries.add(node);
            for (var child : node.entrySet()) collect(child.getValue(), entries);
        }
    }

    private static <T extends Comparable<T>> ByProperty counts(BlockState state, Property<T> prop,
                                                               ToIntFunction<T> cost) {
        var values = new TreeMap<String,Integer>();
        for (T value : prop.getPossibleValues()) values.put(prop.getName(value), cost.applyAsInt(value));
        return new ByProperty("property", prop.getName(), prop.getName(state.getValue(prop)), values);
    }

    // The loot condition identifies the single cost-bearing part for beds,
    // doors, tall flowers and carpet bases. Some plants have only tool-based
    // drops, in which case use the lower half of the double plant.
    private static <T extends Comparable<T>> ByProperty singlePart(BlockState state, Property<T> prop,
            T primary, List<JsonObject> entries, String item) {
        for (var entry : entries) {
            if (!entry.get("name").getAsString().equals(item) || !entry.has("condition")) continue;
            var test = entry.get("condition");
            if (!test.isJsonObject()) continue;
            var condition = test.getAsJsonObject();
            if (!condition.has("state") || !condition.get("type").getAsString().equals("minecraft:match_block"))
                continue;
            var value = condition.getAsJsonObject("state").get(prop.getName());
            if (value != null) {
                String chosen = value.getAsString();
                return counts(state, prop, v -> prop.getName(v).equals(chosen) ? 1 : 0);
            }
        }
        return counts(state, prop, v -> v.equals(primary) ? 1 : 0);
    }

    private static Object quantity(BlockState state, List<JsonObject> entries, String item) {
        if (state.hasProperty(SLAB_TYPE))
            return counts(state, SLAB_TYPE, type -> type == SlabType.DOUBLE ? 2 : 1);
        if (state.hasProperty(DOUBLE_BLOCK_HALF))
            return singlePart(state, DOUBLE_BLOCK_HALF, DoubleBlockHalf.LOWER, entries, item);
        if (state.hasProperty(BED_PART))
            return singlePart(state, BED_PART, BedPart.HEAD, entries, item);
        if (state.getBlock() instanceof MossyCarpetBlock)
            return singlePart(state, MossyCarpetBlock.BASE, true, entries, item);
        // These properties are quantities, unlike age, moisture or power.
        // In particular, silk-touch turtle egg loot always has count one.
        for (var amount : List.of(CANDLES, PICKLES, EGGS, LAYERS, FLOWER_AMOUNT, SEGMENT_AMOUNT))
            if (state.hasProperty(amount)) return counts(state, amount, n -> n);
        if (state.getBlock() instanceof MultifaceBlock || state.getBlock() instanceof VineBlock) {
            var faces = Arrays.stream(Direction.values()).map(MultifaceBlock::getFaceProperty)
                .filter(state::hasProperty).map(Property::getName).sorted().toList();
            if (faces.isEmpty()) throw new IllegalStateException("No face properties on " + state);
            return new Faces("faces", faces);
        }
        return ONE;
    }

    private static List<Ingredient> placement(BlockState state, LevelReader level) throws Exception {
        Block block = state.getBlock();
        if (state.isAir()) return List.of();
        if (block instanceof LiquidBlock) {
            // An Item up to MC 26.3, its registry key from 26.4.
            Object bucket = state.getFluidState().getType().getBucket();
            String item = bucket instanceof ResourceKey<?> key ? key.identifier().toString() : id((Item) bucket);
            return List.of(new Ingredient(item, counts(state, LiquidBlock.LEVEL, n -> n == 0 ? 1 : 0)));
        }
        // The registered block-item mapping includes crops, tripwire, dust
        // and wall variants whose placing item does not share the block ID.
        var entries = loot(block);
        if (block.asItem() != Items.AIR) {
            String item = id(block.asItem());
            return List.of(new Ingredient(item, quantity(state, entries, item)));
        }
        // A piston head picks the base but costs nothing. Require loot
        // evidence before using the picked item for a derived state.
        var picked = state.getCloneItemStack(level, BlockPos.ZERO, false);
        if (picked.isEmpty() || entries.isEmpty()) return List.of();
        String item = id(picked.getItem());
        var drops = new TreeSet<String>();
        for (var entry : entries) drops.add(entry.get("name").getAsString());
        if (block instanceof FlowerPotBlock || block instanceof CandleCakeBlock) {
            // Pick-block gives the plant or cake. The other ingredient is
            // the distinct item in the pot or candle cake loot table.
            drops.remove(item);
            if (drops.size() != 1) throw new IllegalStateException("Ambiguous contents for " + state);
            return List.of(new Ingredient(item, ONE), new Ingredient(drops.first(), ONE));
        }
        if (!drops.contains(item)) throw new IllegalStateException("Unverified placement for " + state);
        return List.of(new Ingredient(item, quantity(state, entries, item)));
    }

    static void write(LevelReader level, Consumer<BlockState> select, Path output) throws Exception {
        var lookup = net.minecraft.data.registries.VanillaRegistries.createWorldLookup();
        for (var init : BuiltInRegistries.DATA_COMPONENT_INITIALIZERS.build(lookup)) init.apply();
        var items = new TreeMap<String,ItemInfo>();
        for (var item : BuiltInRegistries.ITEM) {
            Block block = null;
            if (item instanceof BlockItem placed) block = placed.getBlock();
            else if (item instanceof BucketItem bucket && !bucket.getContent().defaultFluidState().isEmpty())
                block = bucket.getContent().defaultFluidState().createLegacyBlock().getBlock();
            items.put(id(item), new ItemInfo(item.getDefaultMaxStackSize(), block == null ? null : id(block)));
        }
        var blocks = new TreeMap<String,List<Ingredient>>();
        for (var block : BuiltInRegistries.BLOCK) {
            var state = block.defaultBlockState();
            select.accept(state);
            var parts = placement(state, level);
            for (var part : parts) {
                if (!items.containsKey(part.item()) || part.item().equals(id(Items.AIR)))
                    throw new IllegalStateException("Unknown placement item on " + state);
            }
            blocks.put(id(block), parts);
        }
        try (var out = Files.newBufferedWriter(output)) {
            new Gson().toJson(new Catalog(items, blocks), out);
        }
    }
}
