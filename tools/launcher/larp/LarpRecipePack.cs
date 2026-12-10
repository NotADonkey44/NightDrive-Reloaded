using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Text;

// The portable format stores only typed graphics state and shader references.
// Shader containers are written only by the local resolver, outside the pack.
internal static class LarpRecipePack {
    static readonly string[] Names={"created-pipelines.bin","slow-pipelines.bin","all-pipelines.bin"};
    const string Magic="NDRLARP1", Recipes="VICPSOS1";
    static readonly Dictionary<uint,uint> StateSizes=new Dictionary<uint,uint> {
        {8,328},{9,4},{10,44},{11,52},{13,4},{14,4},{15,36},{16,4},{17,8},{21,56}
    };
    static void Require(bool ok,string message="Invalid larp pipeline recipe data.") {if(!ok)throw new InvalidDataException(message);}
    static byte[] Exact(BinaryReader input,int length) {var data=input.ReadBytes(length);Require(data.Length==length);return data;}
    static void Header(BinaryReader input,string text) {Require(Encoding.ASCII.GetString(Exact(input,text.Length))==text,"Unrecognized larp recipe format.");}
    static void CheckBody(byte[] body,HashSet<ulong> shaders) {
        using(var input=new BinaryReader(new MemoryStream(body,false))) {
            int count=input.ReadByte(), stages=0;
            Require(count>=1&&count<=8);
            for(int i=0;i<count;i++) {
                int stage=input.ReadByte();Require(stage<8&&(stages&(1<<stage))==0);
                stages|=1<<stage;shaders.Add(input.ReadUInt64());
            }
            int graphics=input.ReadByte();
            Require(graphics==0?stages==(1<<5):graphics==1&&(stages&(1<<5))==0);
            while(graphics==1&&input.BaseStream.Position<input.BaseStream.Length) {
                uint kind=input.ReadUInt32(),length=input.ReadUInt32(),size;
                Require(length<=input.BaseStream.Length-input.BaseStream.Position);
                if(kind!=12) {Require(StateSizes.TryGetValue(kind,out size)&&length==size);Exact(input,(int)length);continue;}
                using(var layout=new BinaryReader(new MemoryStream(Exact(input,(int)length),false))) {
                    uint elements=layout.ReadUInt32();Require(elements<=32);
                    for(uint j=0;j<elements;j++) {
                        uint n=layout.ReadUInt32();Require(n>0&&n<=layout.BaseStream.Length-layout.BaseStream.Position);
                        Require(Exact(layout,(int)n).All(c=>c>=32&&c<=126));Exact(layout,24);
                    }
                    Require(layout.BaseStream.Position==layout.BaseStream.Length);
                }
            }
            Require(input.BaseStream.Position==input.BaseStream.Length);
        }
    }
    static void TransferCatalog(BinaryReader input,BinaryWriter output,long length,HashSet<ulong> shaders) {
        Require(length>8&&length<=input.BaseStream.Length-input.BaseStream.Position);
        long end=input.BaseStream.Position+length;
        Header(input,Recipes);output.Write(Encoding.ASCII.GetBytes(Recipes));
        while(input.BaseStream.Position<end) {
            Require(end-input.BaseStream.Position>=4);
            uint n=input.ReadUInt32();Require(n>0&&n<=128*1024&&n<=end-input.BaseStream.Position);
            byte[] body=Exact(input,(int)n);CheckBody(body,shaders);output.Write(n);output.Write(body);
        }
    }
    static byte[] TitleId(string title) {using(var file=File.OpenRead(title))using(var hash=SHA256.Create())return hash.ComputeHash(file);}
    internal static void Export(string catalog,string title,string pack) {
        var paths=Names.Select(n=>Path.Combine(catalog,n)).ToArray();
        Require(File.Exists(paths[0]),"No startup recipe list to export.");
        var temp=pack+"."+Guid.NewGuid().ToString("N");
        try {
            using(var output=new BinaryWriter(new FileStream(temp,FileMode.CreateNew))) {
                output.Write(Encoding.ASCII.GetBytes(Magic));output.Write(TitleId(title));
                for(int i=0;i<paths.Length;i++) {
                    if(!File.Exists(paths[i])){output.Write(0L);continue;}
                    using(var input=new BinaryReader(File.OpenRead(paths[i]))) {
                        output.Write(input.BaseStream.Length);
                        TransferCatalog(input,output,input.BaseStream.Length,new HashSet<ulong>());
                    }
                }
            }
            File.Move(temp,pack);
        } finally {if(File.Exists(temp))File.Delete(temp);}
    }
    internal static void Stage(string pack,string title,string stage,string refs) {
        var shaders=new HashSet<ulong>();
        using(var input=new BinaryReader(File.OpenRead(pack))) {
            Header(input,Magic);
            Require(Exact(input,32).SequenceEqual(TitleId(title)),"This recipe pack is for a different title executable.");
            foreach(var name in Names) {
                long size=input.ReadInt64();
                if(size==0&&name!=Names[0])continue;
                using(var output=new BinaryWriter(new FileStream(Path.Combine(stage,name),FileMode.CreateNew)))
                    TransferCatalog(input,output,size,shaders);
            }
            Require(input.BaseStream.Position==input.BaseStream.Length);
        }
        File.WriteAllLines(refs,shaders.OrderBy(x=>x).Select(x=>x.ToString("x16",CultureInfo.InvariantCulture)));
    }
    internal static void Test(string temp) {
        var source=Directory.CreateDirectory(Path.Combine(temp,"portable-source")).FullName;
        var stage=Directory.CreateDirectory(Path.Combine(temp,"portable-stage")).FullName;
        var title=Path.Combine(temp,"portable-title");File.WriteAllText(title,"fixture");
        var pack=Path.Combine(temp,"portable.vlarp");var refs=Path.Combine(temp,"portable-refs");
        var catalog=Path.Combine(source,Names[0]);
        using(var output=new BinaryWriter(File.Create(catalog))) {
            output.Write(Encoding.ASCII.GetBytes(Recipes));output.Write(11);output.Write((byte)1);output.Write((byte)5);output.Write(9UL);output.Write((byte)0);
        }
        File.WriteAllText(Path.Combine(source,"created-shaders.bin"),"not portable");
        Export(source,title,pack);Stage(pack,title,stage,refs);
        Require(File.ReadAllBytes(catalog).SequenceEqual(File.ReadAllBytes(Path.Combine(stage,Names[0])))&&
            File.ReadAllLines(refs).SequenceEqual(new[]{"0000000000000009"})&&new FileInfo(pack).Length==87);
        File.WriteAllText(title,"different");
        bool refused=false;try{Stage(pack,title,stage,refs);}catch(InvalidDataException){refused=true;}
        Require(refused,"Recipe pack accepted a different title.");
        File.AppendAllText(catalog,"DXBC");refused=false;
        try{Export(source,title,pack+".bad");}catch(InvalidDataException){refused=true;}
        Require(refused&&!File.Exists(pack+".bad"),"Malformed catalog was exported.");
    }
}
