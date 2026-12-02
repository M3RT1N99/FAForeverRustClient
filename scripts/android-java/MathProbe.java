// The map check's probe of the Java runtime's own arithmetic (src-tauri/src/android/map_check.rs).
//
// java.lang.Math may give results that differ in the last bit from one CPU to another: HotSpot
// computes some of its functions with code of its own for each architecture (Intel's on x86_64,
// its own or fdlibm's on arm64), and Math promises only one ulp. StrictMath is fdlibm, in Java,
// on every one. The map generator calls both, Math in its texture compressor (jsquish). So this
// hashes each function's results over the same inputs, a line for each:
//
//   math <tier> <function> <inputs> <the SHA-256's first 16 hex digits> <results unlike StrictMath's>
//
// The PC writes the same lines with the desktop's Java (map_check_math.txt), and a line that
// differs names the function whose results do, whether or not a map differs.
//
// The tier is in the JVM's options, and its name the first argument: -Xint for the interpreter,
// and -Xcomp -XX:CompileCommand=compileonly,MathProbe::* with -XX:TieredStopAtLevel=1 for C1 or
// -XX:-TieredCompilation for C2, which compile this class's methods before they first run.
//
// Built by scripts/ensure-neroxis-android.mjs with --release 17: Math and StrictMath, Random and
// MessageDigest are all it needs.

import java.security.MessageDigest;
import java.util.HexFormat;
import java.util.Random;

public final class MathProbe {
  // The functions of Math and StrictMath the generator calls (1.20.1, 1.21.2 and 1.22.2, from
  // their classes' constant pools), but those that round to an integer, which no CPU changes.
  // sqrt is exact on every one: its lines say the probe itself is the same.
  private static final String[] FUNCTIONS = {
    "Math.sin", "Math.cos", "Math.tan", "Math.asin", "Math.acos", "Math.atan", "Math.atan2",
    "Math.exp", "Math.log", "Math.pow", "Math.sqrt", "Math.tanh",
    "StrictMath.sin", "StrictMath.cos", "StrictMath.tan", "StrictMath.acos", "StrictMath.atan2",
    "StrictMath.log", "StrictMath.pow", "StrictMath.sqrt",
  };
  // Seeded inputs of each function, beside the edge values: Random is specified to the bit.
  private static final int SEEDED = 4096;
  private static final double[] EDGES = edges();

  public static void main(String[] args) throws Exception {
    String tier = args.length > 0 ? args[0] : "default";
    System.out.println("math " + tier + " jvm " + System.getProperty("java.vm.version") + " "
        + System.getProperty("os.arch"));
    for (int f = 0; f < FUNCTIONS.length; f++) {
      double[][] inputs = inputs(name(f));
      double[] x = inputs[0];
      double[] y = inputs[1];
      double[] results = new double[x.length];
      apply(f, x, y, results);
      String unlike = "-";
      if (FUNCTIONS[f].startsWith("Math.")) {
        int count = 0;
        for (int i = 0; i < x.length; i++) {
          long strict = Double.doubleToLongBits(strict(name(f), x[i], y[i]));
          if (Double.doubleToLongBits(results[i]) != strict) {
            count++;
          }
        }
        unlike = Integer.toString(count);
      }
      System.out.println("math " + tier + " " + FUNCTIONS[f] + " " + x.length + " " + hash(results)
          + " " + unlike);
    }
  }

  // One function over all its inputs, the loop in this class, so a tier that compiles it
  // compiles the function's call too.
  private static void apply(int f, double[] x, double[] y, double[] out) {
    for (int i = 0; i < x.length; i++) {
      out[i] = switch (f) {
        case 0 -> Math.sin(x[i]);
        case 1 -> Math.cos(x[i]);
        case 2 -> Math.tan(x[i]);
        case 3 -> Math.asin(x[i]);
        case 4 -> Math.acos(x[i]);
        case 5 -> Math.atan(x[i]);
        case 6 -> Math.atan2(x[i], y[i]);
        case 7 -> Math.exp(x[i]);
        case 8 -> Math.log(x[i]);
        case 9 -> Math.pow(x[i], y[i]);
        case 10 -> Math.sqrt(x[i]);
        case 11 -> Math.tanh(x[i]);
        case 12 -> StrictMath.sin(x[i]);
        case 13 -> StrictMath.cos(x[i]);
        case 14 -> StrictMath.tan(x[i]);
        case 15 -> StrictMath.acos(x[i]);
        case 16 -> StrictMath.atan2(x[i], y[i]);
        case 17 -> StrictMath.log(x[i]);
        case 18 -> StrictMath.pow(x[i], y[i]);
        case 19 -> StrictMath.sqrt(x[i]);
        default -> throw new IllegalArgumentException("no function " + f);
      };
    }
  }

  // StrictMath's result of the function of that name, which every CPU gives alike.
  private static double strict(String name, double x, double y) {
    return switch (name) {
      case "sin" -> StrictMath.sin(x);
      case "cos" -> StrictMath.cos(x);
      case "tan" -> StrictMath.tan(x);
      case "asin" -> StrictMath.asin(x);
      case "acos" -> StrictMath.acos(x);
      case "atan" -> StrictMath.atan(x);
      case "atan2" -> StrictMath.atan2(x, y);
      case "exp" -> StrictMath.exp(x);
      case "log" -> StrictMath.log(x);
      case "pow" -> StrictMath.pow(x, y);
      case "sqrt" -> StrictMath.sqrt(x);
      case "tanh" -> StrictMath.tanh(x);
      default -> throw new IllegalArgumentException("no function " + name);
    };
  }

  private static String name(int f) {
    return FUNCTIONS[f].substring(FUNCTIONS[f].indexOf('.') + 1);
  }

  // Both arguments of each input of the function of that name: the edge values, each with each
  // for atan2 and pow, then the seeded ones in its range. Math's function and StrictMath's get
  // the same.
  private static double[][] inputs(String name) {
    boolean two = name.equals("atan2") || name.equals("pow");
    int edges = two ? EDGES.length * EDGES.length : EDGES.length;
    double[] x = new double[edges + SEEDED];
    double[] y = new double[x.length];
    for (int i = 0; i < edges; i++) {
      x[i] = two ? EDGES[i / EDGES.length] : EDGES[i];
      y[i] = two ? EDGES[i % EDGES.length] : 0;
    }
    Random random = new Random(name.hashCode());
    for (int i = edges; i < x.length; i++) {
      // A fourth of them from a wider range.
      boolean wide = random.nextInt(4) == 0;
      double u = random.nextDouble();
      double v = random.nextDouble();
      switch (name) {
        case "sin", "cos", "tan" -> x[i] = wide ? (u * 2 - 1) * 1e6 : (u * 2 - 1) * 64 * Math.PI;
        case "asin", "acos" -> x[i] = u * 2 - 1;
        case "atan" -> x[i] = wide ? (u * 2 - 1) * 1e3 : (u * 2 - 1) * 4;
        case "atan2" -> {
          double scale = wide ? 1e3 : 1;
          x[i] = (u * 2 - 1) * scale;
          y[i] = (v * 2 - 1) * scale;
        }
        case "exp" -> x[i] = wide ? -745 + u * 1455 : (u * 2 - 1) * 20;
        case "log" -> x[i] = wide ? StrictMath.exp((u * 2 - 1) * 700) : u * 100;
        // The wider ones with a negative base and a whole exponent, as a square or a cube has.
        case "pow" -> {
          x[i] = wide ? -(1 + u * 9) : u * 1000;
          y[i] = wide ? Math.floor(v * 21) - 10 : (v * 2 - 1) * 10;
        }
        case "sqrt" -> x[i] = u * 1e6;
        case "tanh" -> x[i] = (u * 2 - 1) * 25;
        default -> throw new IllegalArgumentException("no inputs for " + name);
      }
    }
    return new double[][] {x, y};
  }

  private static double[] edges() {
    double[] magnitudes = {
      0.0, Double.MIN_VALUE, Double.MIN_NORMAL, 1e-300, 1e-8, 0.5, 1.0, 2.0, Math.PI / 4,
      Math.PI / 2, Math.PI, 2 * Math.PI, 1e8, 1e15, 1e300, Double.MAX_VALUE,
      Double.POSITIVE_INFINITY,
    };
    double[] values = new double[magnitudes.length * 2 + 1];
    for (int i = 0; i < magnitudes.length; i++) {
      values[2 * i] = magnitudes[i];
      values[2 * i + 1] = -magnitudes[i];
    }
    values[values.length - 1] = Double.NaN;
    return values;
  }

  // The results' bits, every NaN as Java's one NaN: which NaN an instruction makes is the CPU's,
  // and no Java code can tell them apart.
  private static String hash(double[] results) throws Exception {
    MessageDigest sha256 = MessageDigest.getInstance("SHA-256");
    byte[] bytes = new byte[8];
    for (double result : results) {
      long bits = Double.doubleToLongBits(result);
      for (int b = 0; b < 8; b++) {
        bytes[b] = (byte) (bits >>> (56 - 8 * b));
      }
      sha256.update(bytes);
    }
    return HexFormat.of().formatHex(sha256.digest()).substring(0, 16);
  }
}
