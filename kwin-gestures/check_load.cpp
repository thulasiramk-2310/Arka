// Loads arka-gestures.so as KWin's PluginManager does and checks that KWin would accept it.
#include <plugin.h>

#include <QCoreApplication>
#include <QPluginLoader>

#include <cstdio>

int main(int argc, char **argv)
{
    QCoreApplication app(argc, argv);
    if (argc != 2) {
        std::fprintf(stderr, "usage: check_load PLUGIN.so\n");
        return 2;
    }
    QPluginLoader loader(QString::fromLocal8Bit(argv[1]));
    const QString iid = loader.metaData().value(QStringLiteral("IID")).toString();
    if (iid != QLatin1String(PluginFactory_iid)) {
        std::fprintf(stderr, "wrong IID: %s\n", qPrintable(iid));
        return 1;
    }
    auto *factory = qobject_cast<KWin::PluginFactory *>(loader.instance());
    if (!factory) {
        std::fprintf(stderr, "KWin would refuse the plugin: %s\n", qPrintable(loader.errorString()));
        return 1;
    }
    std::puts("KWin can load the plugin");
    return 0;
}
