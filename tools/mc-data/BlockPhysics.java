// Compiled in source-file mode by refresh-block-data against the target
// server's own extracted classes. Only the server data generator runs, without a client or save.
import com.google.gson.Gson;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.Proxy;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Locale;
import java.util.HashMap;
import java.util.Map;
import java.util.List;
import java.util.ArrayList;
import java.util.TreeMap;
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.item.GameMasterBlockItem;
import net.minecraft.world.level.LevelReader;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.Property;

class BlockPhysics {
    // A single block surrounded by air in daylight. Keep unsupported queries
    // fatal so a new survival rule cannot silently become a guessed fact.
    private static BlockState current;
    private static LevelReader emptyLevel() {
        return (LevelReader) Proxy.newProxyInstance(LevelReader.class.getClassLoader(),
            new Class<?>[]{LevelReader.class}, (proxy, method, args) -> {
                var air = Blocks.AIR.defaultBlockState();
                return switch (method.getName()) {
                    case "getBlockState" -> BlockPos.ZERO.equals(args[0]) ? current : air;
                    case "getFluidState" -> (BlockPos.ZERO.equals(args[0]) ? current : air).getFluidState();
                    case "getBlockEntity" -> null;
                    case "registryAccess" -> net.minecraft.core.RegistryAccess.fromRegistryOfRegistries(
                        BuiltInRegistries.REGISTRY);
                    case "getMinY" -> -64;
                    case "getHeight" -> 384;
                    case "getRawBrightness", "getMaxLocalRawBrightness", "getBrightness" -> 15;
                    case "getSkyDarken" -> 0;
                    case "isClientSide" -> false;
                    default -> {
                        if (method.isDefault()) yield InvocationHandler.invokeDefault(proxy, method, args);
                        throw new UnsupportedOperationException(method.toString());
                    }
                };
            });
    }

    record Facts(boolean conductor, boolean collisionFullCube, boolean canOcclude,
                 boolean solidRender, boolean fullOutline, boolean model,
                 boolean air, boolean signalSource, boolean wireSupport, boolean trapdoor,
                 boolean requiresSupport, boolean gravity, boolean operatorOnly, boolean dynamic,
                 int sturdy, int connects, String push, String instrument, float blastResistance) {}

    private static Facts measure(BlockState state, LevelReader level) {
        current = state;
        Block block = state.getBlock();
        var pos = BlockPos.ZERO;
        int sturdy = 0, connects = 0;
        // The bit order is part of the data format, independent of Java enum ordinals.
        Direction[] faces = {Direction.NORTH, Direction.SOUTH, Direction.WEST, Direction.EAST,
                             Direction.UP, Direction.DOWN};
        for (int i = 0; i < faces.length; ++i) {
            if (state.isFaceSturdy(level, pos, faces[i])) sturdy |= 1 << i;
            if (i < 4 && state.shouldRedstoneWireConnectTo(level, pos, faces[i])) connects |= 1 << i;
        }
        return new Facts(state.isRedstoneConductor(level, pos),
            state.isCollisionShapeFullBlock(level, pos), state.canOcclude(),
            state.isSolidRender(), Block.isShapeFullBlock(state.getShape(level, pos)),
            state.getRenderShape() == RenderShape.MODEL, state.isAir(),
            state.isSignalSource(), Blocks.REDSTONE_WIRE.defaultBlockState().canSurvive(level, pos.above()),
            block instanceof TrapDoorBlock, !state.canSurvive(level, pos), block instanceof Fallable,
            block instanceof GameMasterBlock || block.asItem() instanceof GameMasterBlockItem,
            block.hasDynamicShape(), sturdy, connects,
            state.getPistonPushReaction().name().toLowerCase(Locale.ROOT),
            state.instrument().getSerializedName(), block.getExplosionResistance());
    }

    // Project out properties that never change an answer. Check every
    // combination of the other axes before dropping a property.
    private static <T extends Comparable<T>> boolean matters(Property<T> key, BlockState base,
                                                              Map<BlockState, Facts> states) {
        for (var entry : states.entrySet()) {
            var reset = entry.getKey().setValue(key, base.getValue(key));
            if (!entry.getValue().equals(states.get(reset))) return true;
        }
        return false;
    }

    private static <T extends Comparable<T>> String value(BlockState state, Property<T> key) {
        return key.getName(state.getValue(key));
    }

    record Variant(Map<String, String> when, Facts facts) {}
    record Profile(String javaClass, boolean blockEntity, int light, float strength,
                   int lightDampening, boolean emptyCollision,
                   int states, Facts base, Map<String, String> defaults, List<Variant> variants) {}

    private static Profile profile(Block block, LevelReader level) {
        var base = block.defaultBlockState();
        var states = new HashMap<BlockState, Facts>();
        for (var state : block.getStateDefinition().getPossibleStates()) {
            try {
                states.put(state, measure(state, level));
            } catch (Throwable error) {
                throw new IllegalStateException("Measuring " + state, error);
            }
        }
        var axes = base.getProperties().stream().filter(k -> matters(k, base, states)).toList();
        var defaults = new TreeMap<String, String>();
        for (var key : axes) defaults.put(key.getName(), value(base, key));
        var reduced = new java.util.LinkedHashMap<Map<String, String>, Facts>();
        for (var state : block.getStateDefinition().getPossibleStates()) {
            var key = new TreeMap<String, String>();
            for (var prop : axes) key.put(prop.getName(), value(state, prop));
            var prev = reduced.put(key, states.get(state));
            if (prev != null && !prev.equals(states.get(state)))
                throw new IllegalStateException("Lossy state projection at " + state);
        }
        var variants = new ArrayList<Variant>();
        reduced.forEach((key, facts) -> {
            if (!facts.equals(states.get(base))) variants.add(new Variant(key, facts));
        });
        current = base;
        return new Profile(block.getClass().getName(), base.hasBlockEntity(), base.getLightEmission(),
            base.getDestroySpeed(level, BlockPos.ZERO),
            base.getLightDampening(), base.getCollisionShape(level, BlockPos.ZERO).isEmpty(),
            states.size(), states.get(base), defaults, variants);
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var level = emptyLevel();
        var results = new TreeMap<String, Profile>();
        for (var block : BuiltInRegistries.BLOCK) {
            results.put(BuiltInRegistries.BLOCK.getKey(block).toString(), profile(block, level));
        }
        BlockMaterials.write(level, state -> current = state, Path.of(args[1]));
        try (var out = Files.newBufferedWriter(Path.of(args[0]))) {
            new Gson().toJson(results, out);
        }
    }
}
