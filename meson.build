project(
  'netease-cloud-music-gtk4',
  'rust',
  version: '2.5.4',
  meson_version: '>= 0.59.0',
  default_options: ['warning_level=2', 'werror=false', 'buildtype=release'],
)

i18n = import('i18n')

gnome = import('gnome')

# openssl-sys supports OpenSSL 1.1.0 or newer (excluding unsupported major versions).
dependency('openssl', version: '>= 1.1.0')
dependency('dbus-1')

# Match the native requirements of gtk4's gnome_46 feature and adw's v1_6.
# libadwaita 1.6 itself requires GTK 4.15.2+ to build (GTK 4.16 on the stable line).
dependency('glib-2.0', version: '>= 2.80')
dependency('gio-2.0', version: '>= 2.80')
dependency('gobject-2.0', version: '>= 2.80')
dependency('cairo', version: '>= 1.16')
dependency('cairo-gobject', version: '>= 1.16')
dependency('graphene-gobject-1.0', version: '>= 1.10')
dependency('pango', version: '>= 1.52')
dependency('gdk-pixbuf-2.0', version: '>= 2.42')
dependency('gtk4', version: '>= 4.14')
dependency('libadwaita-1', version: '>= 1.6')

# GstPlay is available from GStreamer 1.20. Keep the GStreamer components aligned.
dependency('gstreamer-1.0', version: '>= 1.20')
dependency('gstreamer-base-1.0', version: '>= 1.20')
dependency('gstreamer-audio-1.0', version: '>= 1.20')
dependency('gstreamer-video-1.0', version: '>= 1.20')
dependency('gstreamer-play-1.0', version: '>= 1.20')
dependency('gstreamer-plugins-base-1.0', version: '>= 1.20')
dependency('gstreamer-plugins-bad-1.0', version: '>= 1.20')
dependency('gstreamer-bad-audio-1.0', version: '>= 1.20')

cargo_sources = files(
  'Cargo.toml',
)

subdir('data')
subdir('src')
subdir('po')

gnome.post_install(
  glib_compile_schemas: true,
  gtk_update_icon_cache: true,
  update_desktop_database: true,
)
