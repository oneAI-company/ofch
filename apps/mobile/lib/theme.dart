import 'package:material_ui/material_ui.dart';

class OneAiPalette extends ThemeExtension<OneAiPalette> {
  const OneAiPalette({
    required this.canvas,
    required this.surface,
    required this.surfaceSubtle,
    required this.border,
    required this.borderSubtle,
    required this.inkPrimary,
    required this.inkSecondary,
    required this.inkMuted,
    required this.pine,
    required this.pineSoft,
    required this.amber,
    required this.error,
  });

  final Color canvas;
  final Color surface;
  final Color surfaceSubtle;
  final Color border;
  final Color borderSubtle;
  final Color inkPrimary;
  final Color inkSecondary;
  final Color inkMuted;
  final Color pine;
  final Color pineSoft;
  final Color amber;
  final Color error;

  static const light = OneAiPalette(
    canvas: Color(0xFFF7F6F2),
    surface: Color(0xFFFFFFFF),
    surfaceSubtle: Color(0xFFF0EEE8),
    border: Color(0xFFE0DDD3),
    borderSubtle: Color(0xFFEAE7DF),
    inkPrimary: Color(0xFF131715),
    inkSecondary: Color(0xFF4B534E),
    inkMuted: Color(0xFF7B837D),
    pine: Color(0xFF154236),
    pineSoft: Color(0xFFE7F0EC),
    amber: Color(0xFFB7791F),
    error: Color(0xFFB83B2A),
  );

  static const dark = OneAiPalette(
    canvas: Color(0xFF111816),
    surface: Color(0xFF17201D),
    surfaceSubtle: Color(0xFF1D2824),
    border: Color(0xFF2B3833),
    borderSubtle: Color(0xFF222E2A),
    inkPrimary: Color(0xFFEDEBE4),
    inkSecondary: Color(0xFFAAB4AE),
    inkMuted: Color(0xFF7B8781),
    pine: Color(0xFF76C9AD),
    pineSoft: Color(0xFF1B332B),
    amber: Color(0xFFE2A84B),
    error: Color(0xFFE57368),
  );

  @override
  OneAiPalette copyWith({
    Color? canvas,
    Color? surface,
    Color? surfaceSubtle,
    Color? border,
    Color? borderSubtle,
    Color? inkPrimary,
    Color? inkSecondary,
    Color? inkMuted,
    Color? pine,
    Color? pineSoft,
    Color? amber,
    Color? error,
  }) {
    return OneAiPalette(
      canvas: canvas ?? this.canvas,
      surface: surface ?? this.surface,
      surfaceSubtle: surfaceSubtle ?? this.surfaceSubtle,
      border: border ?? this.border,
      borderSubtle: borderSubtle ?? this.borderSubtle,
      inkPrimary: inkPrimary ?? this.inkPrimary,
      inkSecondary: inkSecondary ?? this.inkSecondary,
      inkMuted: inkMuted ?? this.inkMuted,
      pine: pine ?? this.pine,
      pineSoft: pineSoft ?? this.pineSoft,
      amber: amber ?? this.amber,
      error: error ?? this.error,
    );
  }

  @override
  OneAiPalette lerp(ThemeExtension<OneAiPalette>? other, double t) {
    if (other is! OneAiPalette) return this;
    return OneAiPalette(
      canvas: Color.lerp(canvas, other.canvas, t)!,
      surface: Color.lerp(surface, other.surface, t)!,
      surfaceSubtle: Color.lerp(surfaceSubtle, other.surfaceSubtle, t)!,
      border: Color.lerp(border, other.border, t)!,
      borderSubtle: Color.lerp(borderSubtle, other.borderSubtle, t)!,
      inkPrimary: Color.lerp(inkPrimary, other.inkPrimary, t)!,
      inkSecondary: Color.lerp(inkSecondary, other.inkSecondary, t)!,
      inkMuted: Color.lerp(inkMuted, other.inkMuted, t)!,
      pine: Color.lerp(pine, other.pine, t)!,
      pineSoft: Color.lerp(pineSoft, other.pineSoft, t)!,
      amber: Color.lerp(amber, other.amber, t)!,
      error: Color.lerp(error, other.error, t)!,
    );
  }
}

extension OneAiThemeX on BuildContext {
  OneAiPalette get pal => Theme.of(this).extension<OneAiPalette>() ?? OneAiPalette.light;
}

ThemeData buildOneAiTheme(Brightness brightness) {
  final isDark = brightness == Brightness.dark;
  final pal = isDark ? OneAiPalette.dark : OneAiPalette.light;
  final base = isDark ? ThemeData.dark(useMaterial3: true) : ThemeData.light(useMaterial3: true);

  return base.copyWith(
    scaffoldBackgroundColor: pal.canvas,
    colorScheme: ColorScheme(
      brightness: brightness,
      primary: pal.pine,
      onPrimary: isDark ? const Color(0xFF0E1815) : Colors.white,
      secondary: pal.pine,
      onSecondary: isDark ? const Color(0xFF0E1815) : Colors.white,
      error: pal.error,
      onError: Colors.white,
      surface: pal.surface,
      onSurface: pal.inkPrimary,
    ),
    appBarTheme: AppBarTheme(
      backgroundColor: pal.canvas,
      foregroundColor: pal.inkPrimary,
      elevation: 0,
      scrolledUnderElevation: 0,
      surfaceTintColor: Colors.transparent,
      titleSpacing: 16,
    ),
    dividerTheme: DividerThemeData(
      color: pal.borderSubtle,
      thickness: 1,
      space: 1,
    ),
    inputDecorationTheme: InputDecorationTheme(
      filled: true,
      fillColor: pal.surface,
      contentPadding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
      border: OutlineInputBorder(
        borderRadius: BorderRadius.circular(8),
        borderSide: BorderSide(color: pal.border),
      ),
      enabledBorder: OutlineInputBorder(
        borderRadius: BorderRadius.circular(8),
        borderSide: BorderSide(color: pal.border),
      ),
      focusedBorder: OutlineInputBorder(
        borderRadius: BorderRadius.circular(8),
        borderSide: BorderSide(color: pal.pine, width: 1.4),
      ),
    ),
    extensions: [pal],
  );
}

class OneAiBrandBadge extends StatelessWidget {
  const OneAiBrandBadge({super.key, this.size = 24});
  final double size;

  @override
  Widget build(BuildContext context) {
    final isDark = Theme.of(context).brightness == Brightness.dark;
    return Container(
      width: size,
      height: size,
      decoration: BoxDecoration(
        color: isDark ? const Color(0xFFEDEBE4) : const Color(0xFF131715),
        borderRadius: BorderRadius.circular(size * 0.26),
      ),
      alignment: Alignment.center,
      child: Text(
        '1',
        style: TextStyle(
          color: isDark ? const Color(0xFF111816) : Colors.white,
          fontSize: size * 0.56,
          fontWeight: FontWeight.w700,
          height: 1,
        ),
      ),
    );
  }
}
