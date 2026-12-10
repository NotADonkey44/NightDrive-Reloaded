using System;
using System.IO;
using System.Linq;
using System.Xml.Linq;
using System.Xml;
using System.Security.Cryptography;
using System.Text;

internal static class GameLocation {
    internal static string Key(string path){using(var h=SHA256.Create())return BitConverter.ToString(h.ComputeHash(Encoding.UTF8.GetBytes(Path.GetFullPath(path).TrimEnd((char)92).ToUpperInvariant()))).Replace("-","").Substring(0,16);}
    internal static bool Valid(string path){try{return !string.IsNullOrWhiteSpace(path)&&Path.IsPathRooted(path)&&File.Exists(Path.Combine(path,"game_scarlett_master.exe"));}catch(ArgumentException){return false;}catch(NotSupportedException){return false;}}
    static string Read(string file){try{return (string)XElement.Load(file).Element("game");}catch(IOException){return null;}catch(XmlException){return null;}catch(UnauthorizedAccessException){return null;}}
    internal static string Find(string profile,string own){if(Valid(own))return own;var dir=Path.GetDirectoryName(profile);if(!Directory.Exists(dir))return "";var common=Read(Path.Combine(dir,"last-game.xml"));if(Valid(common))return common;return Directory.GetFiles(dir,"launcher*.xml").OrderByDescending(File.GetLastWriteTimeUtc).Select(Read).FirstOrDefault(Valid)??"";}
    internal static void Remember(string profile,string game){if(!Valid(game))return;var dest=Path.Combine(Path.GetDirectoryName(profile),"last-game.xml");if(string.Equals(Read(dest),game,StringComparison.OrdinalIgnoreCase))return;var tmp=dest+"."+Guid.NewGuid().ToString("N");try{new XElement("location",new XElement("game",game)).Save(tmp);try{File.Move(tmp,dest);}catch(IOException){if(!File.Exists(dest))throw;File.Replace(tmp,dest,null);}}finally{if(File.Exists(tmp))File.Delete(tmp);}}
    internal static void Test(string dir){Directory.CreateDirectory(dir);var game=Directory.CreateDirectory(Path.Combine(dir,"game")).FullName;File.WriteAllText(Path.Combine(game,"game_scarlett_master.exe"),"");new XElement("profile",new XElement("game",game)).Save(Path.Combine(dir,"launcher-ui7.xml"));var fresh=Path.Combine(dir,"launcher-next.xml");if(Find(fresh,null)!=game)throw new Exception("Legacy folder not inherited");Remember(fresh,game);File.Delete(Path.Combine(dir,"launcher-ui7.xml"));Remember(fresh,"");if(Find(fresh,"missing")!=game)throw new Exception("Shared folder not retained");}
}
